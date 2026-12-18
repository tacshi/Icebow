use serde::{Deserialize, Serialize};

use crate::sync::SharedConfig;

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
        let (scheme, rest) = match trimmed.split_once("://") {
            Some((scheme, rest)) => {
                let lower = scheme.to_ascii_lowercase();
                match lower.as_str() {
                    "http" | "https" | "socks5" | "socks5h" | "socks4" | "socks4a" => (lower, rest),
                    _ => {
                        return Err(format!(
                            "Unsupported proxy scheme `{scheme}://`. Use http://, https://, socks5://, or socks5h://."
                        ));
                    }
                }
            }
            None => {
                if trimmed.contains(":/") {
                    return Err("Proxy URL must start with http://, https://, socks5://, or socks5h://.".to_owned());
                }
                ("http".to_owned(), trimmed)
            }
        };
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host_port = match authority.rsplit_once('@') {
            Some((_, hp)) => hp,
            None => authority,
        };
        if host_port.is_empty() {
            return Err("Proxy URL must include a host name or IP address.".to_owned());
        }
        let (host, port_str) = if let Some(after_open) = host_port.strip_prefix('[') {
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
            (ipv6, port)
        } else if let Some((h, p)) = host_port.rsplit_once(':') {
            (h, Some(p))
        } else {
            (host_port, None)
        };
        if host.is_empty() {
            return Err("Proxy URL must include a host name or IP address.".to_owned());
        }
        if let Some(p) = port_str {
            match p.parse::<u16>() {
                Ok(n) if n > 0 => {}
                _ => return Err(format!("Proxy port `{p}` must be a number between 1 and 65535.")),
            }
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

    /// Returns `url` with embedded `user:pass@` credentials replaced by `<redacted>@`.
    pub fn redact_url(raw: &str) -> String {
        let trimmed = raw.trim();
        let Some((scheme, rest)) = trimmed.split_once("://") else {
            return trimmed.to_owned();
        };
        let split_at = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (authority, suffix) = rest.split_at(split_at);
        if let Some((_, host_port)) = authority.rsplit_once('@') {
            format!("{scheme}://<redacted>@{host_port}{suffix}")
        } else {
            trimmed.to_owned()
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
        self.windows.iter().min_by_key(|window| {
            let mins = if window.window_mins == 0 { u64::MAX } else { window.window_mins };
            let resets = if window.resets_at_ms == 0 { u64::MAX } else { window.resets_at_ms };
            (window.remaining_pct, mins, resets)
        })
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
            .or_else(|| self.binding_window())
    }

    /// The one window a compact glance shows for an agent running `model`. It comes from the pool
    /// that model draws on, or the first pool listed when no window names it: a spent window
    /// when the pool has one, since nothing runs then, else its 5-hour window, else its weekly
    /// one, else its tightest.
    pub fn glance_window(&self, model: Option<&str>) -> Option<&QuotaWindow> {
        let pool = model.and_then(|model| self.pool_of(model)).or_else(|| Some(&self.windows.first()?.pool))?;
        let pooled = || self.windows.iter().filter(move |window| window.pool == pool);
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

    /// Whether the agent's models draw on more than one pool (Antigravity's Gemini and Claude/GPT),
    /// so that one being spent or working says nothing of another.
    pub fn has_pools(&self) -> bool {
        self.windows.iter().any(|window| window.pool != self.windows[0].pool)
    }

    /// Whether the agent's included quota is currently exhausted.
    pub fn is_spent(&self) -> bool {
        self.spent || self.windows.iter().any(|window| window.remaining_pct == 0)
    }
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

/// Provider-granted quota reset tickets (e.g. Codex `rateLimitResetCredits`).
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
            .and_then(|opt| match_option_choice(opt, raw))
            .map(|choice| choice.name.clone())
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
    option.choices.iter().find(|c| c.value == value).map_or_else(|| value.to_owned(), |c| c.name.clone())
}

fn resolve_option_value<'a>(option: &'a AgentOption, chosen: &'a [Chosen]) -> Option<&'a str> {
    chosen
        .iter()
        .find(|c| c.id == option.id)
        .map(|c| c.value.as_str())
        .filter(|v| !v.is_empty())
        .or_else(|| (!option.chosen.is_empty()).then_some(option.chosen.as_str()))
        .or_else(|| (!option.current.is_empty()).then_some(option.current.as_str()))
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
    /// Whether this host prevents idle system sleep (display may still sleep).
    #[serde(default)]
    pub keep_awake: KeepAwake,
    /// Whether this host is actively holding an OS wake assertion right now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub awake_now: bool,
    /// Whether paired devices may tunnel unprivileged localhost ports (e.g. dev servers) on this host.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_tunnels: bool,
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
    pub connections: Vec<crate::ConnectionAccountSummary>,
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
}

impl HostSettings {
    /// Whether `Auto` agent source prioritizes globally installed agents on PATH over Icebow's managed copy.
    pub fn prefers_global_agents(&self) -> bool {
        !self.prefer_managed_agents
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
    (s.len() >= scheme.len() && s[..scheme.len()].eq_ignore_ascii_case(scheme)).then(|| &s[scheme.len()..])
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_from_an_older_host_read_with_what_it_did_not_say_left_empty() {
        let older: HostSettings = serde_json::from_str(r#"{"name":"Ada's Mac","later":true}"#).unwrap();
        assert_eq!(older.name, "Ada's Mac");
        assert!(older.agents.is_empty() && older.taking.is_none());
        assert_eq!(older.keep_awake, KeepAwake::WhileBusy);
        assert!(!older.awake_now);
        let offer: AgentOffer = serde_json::from_str(r#"{"id":"codex-acp","name":"Codex","found":true}"#).unwrap();
        assert!(offer.quota.is_none());
    }

    #[test]
    fn keep_awake_round_trips_and_parses_aliases() {
        for mode in [KeepAwake::Off, KeepAwake::WhileBusy, KeepAwake::Always] {
            assert_eq!(KeepAwake::parse(mode.as_str()), Some(mode));
            let wire = serde_json::to_string(&mode).unwrap();
            assert_eq!(serde_json::from_str::<KeepAwake>(&wire).unwrap(), mode);
        }
        assert_eq!(KeepAwake::parse("while-busy"), Some(KeepAwake::WhileBusy));
        assert_eq!(KeepAwake::parse("busy"), Some(KeepAwake::WhileBusy));
        assert_eq!(KeepAwake::parse("unknown"), None);
    }

    #[test]
    fn agent_source_round_trips_and_parses_aliases() {
        for mode in [AgentSource::Auto, AgentSource::Global, AgentSource::Managed, AgentSource::Custom] {
            assert_eq!(AgentSource::parse(mode.as_str()), Some(mode));
            let wire = serde_json::to_string(&mode).unwrap();
            assert_eq!(serde_json::from_str::<AgentSource>(&wire).unwrap(), mode);
        }
        assert_eq!(AgentSource::parse(""), Some(AgentSource::Auto));
        assert_eq!(AgentSource::parse("existing"), Some(AgentSource::Global));
        assert_eq!(AgentSource::parse("icebow"), Some(AgentSource::Managed));
        assert_eq!(AgentSource::parse("custom_path"), Some(AgentSource::Custom));
        assert_eq!(AgentSource::parse("bogus"), None);
        assert!(HostSettings::default().prefers_global_agents());
    }

    #[test]
    fn proxy_settings_validate_normalize_and_redact() {
        for mode in [ProxyMode::System, ProxyMode::None, ProxyMode::Custom] {
            assert_eq!(ProxyMode::parse(mode.as_str()), Some(mode));
            let wire = serde_json::to_string(&mode).unwrap();
            assert_eq!(serde_json::from_str::<ProxyMode>(&wire).unwrap(), mode);
        }
        assert_eq!(ProxyMode::parse("off"), Some(ProxyMode::None));
        assert_eq!(ProxyMode::parse("direct"), Some(ProxyMode::None));
        assert_eq!(ProxyMode::parse("auto"), Some(ProxyMode::System));
        assert_eq!(ProxyMode::parse("manual"), Some(ProxyMode::Custom));
        assert_eq!(ProxyMode::parse("wat"), None);

        assert_eq!(ProxySettings::validate_url("127.0.0.1:7890"), Ok("http://127.0.0.1:7890".into()));
        assert_eq!(ProxySettings::validate_url("HTTP://127.0.0.1:7890"), Ok("http://127.0.0.1:7890".into()));
        assert_eq!(
            ProxySettings::validate_url("socks5h://alice:secret@127.0.0.1:1080"),
            Ok("socks5h://alice:secret@127.0.0.1:1080".into())
        );
        assert_eq!(ProxySettings::validate_url("http://[::1]:7890"), Ok("http://[::1]:7890".into()));
        assert!(ProxySettings::validate_url("").is_err());
        assert!(ProxySettings::validate_url("ftp://127.0.0.1:21").is_err());
        assert!(ProxySettings::validate_url("http://127.0.0.1:99999").is_err());
        assert!(ProxySettings::validate_url("http://127.0.0.1:0").is_err());
        assert!(ProxySettings::validate_url("http://").is_err());
        assert!(ProxySettings::validate_url("http://[::1:7890").is_err());
        assert!(ProxySettings::validate_url("http://bad host:7890").is_err());

        assert_eq!(
            ProxySettings::redact_url("http://alice:secret@proxy.corp:8080"),
            "http://<redacted>@proxy.corp:8080"
        );
        assert_eq!(ProxySettings::redact_url("http://127.0.0.1:7890"), "http://127.0.0.1:7890");
        assert_eq!(
            ProxySettings::normalize_no_proxy(" localhost ; 127.0.0.1, LOCALHOST , .local \n"),
            "localhost,127.0.0.1,.local"
        );

        let custom_empty = ProxySettings { mode: ProxyMode::Custom, url: String::new(), no_proxy: String::new() };
        assert!(custom_empty.normalized().is_err());

        let older: HostSettings = serde_json::from_str(r#"{"name":"Mac"}"#).unwrap();
        assert_eq!(older.proxy, ProxySettings::default());
        assert!(older.proxy.is_default());
    }

    #[test]
    fn binding_window_picks_lowest_remaining_then_shortest_window_then_earliest_reset() {
        let quota = AgentQuota {
            windows: vec![
                QuotaWindow {
                    id: "7d".into(),
                    label: "Weekly".into(),
                    remaining_pct: 64,
                    window_mins: 10_080,
                    resets_at_ms: 500_000,
                    ..Default::default()
                },
                QuotaWindow {
                    id: "5h".into(),
                    label: "5-hour".into(),
                    remaining_pct: 18,
                    window_mins: 300,
                    resets_at_ms: 900_000,
                    ..Default::default()
                },
            ],
            ..AgentQuota::default()
        };
        assert_eq!(quota.binding_window().map(|w| w.id.as_str()), Some("5h"));
        assert!(!quota.is_spent());

        let tied = AgentQuota {
            windows: vec![
                QuotaWindow {
                    id: "7d".into(),
                    label: "Weekly".into(),
                    remaining_pct: 20,
                    window_mins: 10_080,
                    resets_at_ms: 100_000,
                    ..Default::default()
                },
                QuotaWindow {
                    id: "5h".into(),
                    label: "5-hour".into(),
                    remaining_pct: 20,
                    window_mins: 300,
                    resets_at_ms: 200_000,
                    ..Default::default()
                },
            ],
            ..AgentQuota::default()
        };
        assert_eq!(tied.binding_window().map(|w| w.id.as_str()), Some("5h"));

        let spent = AgentQuota {
            windows: vec![QuotaWindow {
                id: "5h".into(),
                label: "5-hour".into(),
                remaining_pct: 0,
                ..Default::default()
            }],
            ..AgentQuota::default()
        };
        assert!(spent.is_spent());
    }

    #[test]
    fn summary_window_prefers_gemini_five_hour_then_weekly_then_binding() {
        let single_5h = AgentQuota {
            windows: vec![
                QuotaWindow {
                    id: "5h".into(),
                    label: "5-hour".into(),
                    remaining_pct: 100,
                    window_mins: 300,
                    resets_at_ms: 0,
                    ..Default::default()
                },
                QuotaWindow {
                    id: "7d".into(),
                    label: "Weekly".into(),
                    remaining_pct: 75,
                    window_mins: 10_080,
                    resets_at_ms: 0,
                    ..Default::default()
                },
            ],
            ..AgentQuota::default()
        };
        assert_eq!(single_5h.summary_window().map(|w| w.id.as_str()), Some("5h"));

        let multi_5h = AgentQuota {
            windows: vec![
                QuotaWindow {
                    id: "gemini-5h".into(),
                    label: "Gemini · 5-hour".into(),
                    remaining_pct: 45,
                    window_mins: 300,
                    resets_at_ms: 0,
                    ..Default::default()
                },
                QuotaWindow {
                    id: "gemini-7d".into(),
                    label: "Gemini · Weekly".into(),
                    remaining_pct: 56,
                    window_mins: 10_080,
                    resets_at_ms: 0,
                    ..Default::default()
                },
                QuotaWindow {
                    id: "claude-5h".into(),
                    label: "Claude/GPT · 5-hour".into(),
                    remaining_pct: 0,
                    window_mins: 300,
                    resets_at_ms: 0,
                    ..Default::default()
                },
                QuotaWindow {
                    id: "claude-7d".into(),
                    label: "Claude/GPT · Weekly".into(),
                    remaining_pct: 50,
                    window_mins: 10_080,
                    resets_at_ms: 0,
                    ..Default::default()
                },
            ],
            ..AgentQuota::default()
        };
        assert_eq!(multi_5h.summary_window().map(|w| w.id.as_str()), Some("gemini-5h"));

        let claude_first = AgentQuota {
            windows: vec![
                QuotaWindow {
                    id: "3p-5h".into(),
                    label: "Claude/GPT · 5-hour".into(),
                    remaining_pct: 100,
                    window_mins: 300,
                    pool: "Claude/GPT".into(),
                    ..Default::default()
                },
                QuotaWindow {
                    id: "gemini-5h".into(),
                    label: "Gemini · 5-hour".into(),
                    remaining_pct: 91,
                    window_mins: 300,
                    pool: "Gemini".into(),
                    ..Default::default()
                },
            ],
            ..AgentQuota::default()
        };
        assert_eq!(claude_first.summary_window().map(|w| w.id.as_str()), Some("gemini-5h"));

        let weekly_only = AgentQuota {
            windows: vec![QuotaWindow {
                id: "7d".into(),
                label: "Weekly".into(),
                remaining_pct: 75,
                window_mins: 10_080,
                resets_at_ms: 0,
                ..Default::default()
            }],
            ..AgentQuota::default()
        };
        assert_eq!(weekly_only.summary_window().map(|w| w.id.as_str()), Some("7d"));

        let session_fallback = AgentQuota {
            windows: vec![QuotaWindow {
                id: "session".into(),
                label: "Session".into(),
                remaining_pct: 0,
                window_mins: 0,
                resets_at_ms: 1_000,
                ..Default::default()
            }],
            spent: true,
            ..AgentQuota::default()
        };
        assert_eq!(session_fallback.summary_window().map(|w| w.id.as_str()), Some("session"));
    }

    fn window(id: &str, pool: &str, models: &[&str], remaining_pct: u8, window_mins: u64) -> QuotaWindow {
        QuotaWindow {
            id: id.into(),
            label: id.into(),
            remaining_pct,
            window_mins,
            pool: pool.into(),
            models: models.iter().map(|m| (*m).to_owned()).collect(),
            ..Default::default()
        }
    }

    fn antigravity(windows: Vec<QuotaWindow>) -> AgentQuota {
        AgentQuota { windows, ..AgentQuota::default() }
    }

    const GEMINI: &[&str] = &["Gemini 4 Neon", "Gemini 4 Carbon", "Orchestrator (Argon)"];
    const THIRD: &[&str] = &["Claude Opus 5.5", "Claude Sonnet 5.5"];

    fn split_pools() -> AgentQuota {
        antigravity(vec![
            window("gemini-weekly", "Gemini", GEMINI, 16, WEEKLY_MINS),
            window("gemini-5h", "Gemini", GEMINI, 96, FIVE_HOUR_MINS),
            window("3p-weekly", "Claude/GPT", THIRD, 4, WEEKLY_MINS),
            window("3p-5h", "Claude/GPT", THIRD, 100, FIVE_HOUR_MINS),
            window("argon-weekly-1", "Argon", &["Gemini 4 Argon"], 42, WEEKLY_MINS),
        ])
    }

    fn glanced<'a>(quota: &'a AgentQuota, model: Option<&str>) -> Option<&'a str> {
        quota.glance_window(model).map(|w| w.id.as_str())
    }

    #[test]
    fn glance_shows_the_chosen_models_pool_five_hour_window() {
        let quota = split_pools();
        assert_eq!(glanced(&quota, Some("Gemini 4 Neon")), Some("gemini-5h"));
        assert_eq!(glanced(&quota, Some("gemini 4 carbon (high)")), Some("gemini-5h"));
        assert_eq!(glanced(&quota, Some("Claude Sonnet 5.5")), Some("3p-5h"));
    }

    #[test]
    fn glance_falls_back_to_the_pools_weekly_window() {
        let quota = split_pools();
        assert_eq!(glanced(&quota, Some("Gemini 4 Argon")), Some("argon-weekly-1"));
        let no_gemini_5h = antigravity(vec![
            window("gemini-weekly", "Gemini", GEMINI, 16, WEEKLY_MINS),
            window("3p-5h", "Claude/GPT", THIRD, 100, FIVE_HOUR_MINS),
        ]);
        assert_eq!(glanced(&no_gemini_5h, Some("Gemini 4 Neon")), Some("gemini-weekly"));
    }

    #[test]
    fn glance_without_a_named_model_shows_the_first_pool() {
        let quota = split_pools();
        assert_eq!(glanced(&quota, None), Some("gemini-5h"));
        assert_eq!(glanced(&quota, Some("Some New Model")), Some("gemini-5h"));
    }

    #[test]
    fn glance_shows_a_spent_window_over_a_full_five_hour_one() {
        let blocked_pool = antigravity(vec![
            window("gemini-weekly", "Gemini", GEMINI, 0, WEEKLY_MINS),
            window("gemini-5h", "Gemini", GEMINI, 96, FIVE_HOUR_MINS),
            window("3p-weekly", "Claude/GPT", THIRD, 0, WEEKLY_MINS),
        ]);
        assert_eq!(glanced(&blocked_pool, Some("Gemini 4 Neon")), Some("gemini-weekly"));
        let one_pool =
            antigravity(vec![window("5h", "", &[], 100, FIVE_HOUR_MINS), window("7d", "", &[], 0, WEEKLY_MINS)]);
        assert_eq!(glanced(&one_pool, Some("Claude Sonnet 5.5")), Some("7d"));
        // Another pool being spent does not touch the chosen one.
        assert_eq!(glanced(&split_pools(), Some("Gemini 4 Neon")), Some("gemini-5h"));
    }

    #[test]
    fn glance_on_a_single_pool_agent_prefers_its_five_hour_window() {
        let quota =
            antigravity(vec![window("5h", "", &[], 51, FIVE_HOUR_MINS), window("7d", "", &[], 30, WEEKLY_MINS)]);
        assert_eq!(glanced(&quota, Some("Claude Sonnet 5.5")), Some("5h"));
        assert_eq!(glanced(&quota, None), Some("5h"));
        let odd = antigravity(vec![window("day", "", &[], 70, 1_440), window("month", "", &[], 20, 43_200)]);
        assert_eq!(glanced(&odd, None), Some("month"));
        assert_eq!(glanced(&AgentQuota::default(), None), None);
    }

    #[test]
    fn machine_info_summary_and_wire_compat() {
        let empty = MachineInfo::default();
        assert!(empty.is_empty());
        assert_eq!(empty.summary("macOS"), "macOS");
        assert_eq!(empty.summary(""), "?");

        let info = MachineInfo {
            os_version: "Windows 11".into(),
            arch: "x86_64".into(),
            cpu: "AMD Ryzen 9 7950X".into(),
            cores: 32,
            memory_mb: 65_536,
            gpus: vec![MachineGpu { name: "NVIDIA GeForce RTX 4090".into(), vram_mb: 24_564 }],
            capabilities: vec!["cuda".into(), "docker".into()],
            note: "Primary CUDA build box".into(),
        };
        assert!(!info.is_empty());
        assert_eq!(
            info.summary("Windows"),
            "Windows 11, x86_64 \u{b7} AMD Ryzen 9 7950X (32 cores) \u{b7} 64 GB RAM \u{b7} NVIDIA GeForce RTX 4090 (24 GB)"
        );

        let settings = HostSettings {
            name: "Studio PC".into(),
            system: "Windows".into(),
            machine: info.clone(),
            ..HostSettings::default()
        };
        let wire = serde_json::to_value(&settings).unwrap();
        assert_eq!(serde_json::from_value::<HostSettings>(wire).unwrap().machine, info);

        // Older host payload without `machine` deserializes cleanly.
        let legacy = serde_json::json!({ "name": "Old Mac", "system": "macOS" });
        let decoded: HostSettings = serde_json::from_value(legacy).unwrap();
        assert!(decoded.machine.is_empty());
        assert_eq!(decoded.machine.summary(&decoded.system), "macOS");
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
