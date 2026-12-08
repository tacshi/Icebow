use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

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

/// How Alton routes outbound network traffic (relays, agent downloads, GitHub, pushes, and agents).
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
    pub fn is_default(&self) -> bool {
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

    pub fn is_http_url(url: &str) -> bool {
        let lower = url.trim().to_ascii_lowercase();
        lower.starts_with("http://") || lower.starts_with("https://")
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

/// Which installation of a known agent Alton runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentSource {
    /// Follow the host's default install priority (prefer global on PATH when enabled, else Alton's copy).
    #[default]
    Auto,
    /// Use the person's globally installed binary on PATH.
    Global,
    /// Use Alton's managed copy under `~/.alton/agents/<id>`.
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
            "managed" | "alton" => Some(Self::Managed),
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
    /// Whether it could open a session the last time Alton heard from it: `Some(false)` once it
    /// said it must be signed in first, `None` until Alton knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_in: Option<bool>,
    /// Who it is signed in as, as it says: an email and a plan, or how it signed in.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub account: String,
    /// The ways it signs in, each its own login, run in a terminal of Alton's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sign_ins: Vec<SignIn>,
    /// Current quota windows, reset timers, and reset tickets for this agent, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota: Option<AgentQuota>,
    /// Whether the person turned this agent off in Alton.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
    /// Whether this agent supports signing out from Alton.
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

    /// Both the 5-hour and weekly summary windows when an agent reports both (used when a single
    /// provider owns the collapsed quota strip). When the 5-hour window belongs to a named pool
    /// (such as Antigravity's Gemini pool), the weekly window is matched from the same pool so
    /// pools are never mixed.
    pub fn summary_window_pair(&self) -> Option<(&QuotaWindow, &QuotaWindow)> {
        let five_h = self.pick_summary_window(FIVE_HOUR_MINS)?;
        let weekly = if !five_h.pool.is_empty() {
            self.windows
                .iter()
                .find(|window| window.window_mins == WEEKLY_MINS && window.pool.eq_ignore_ascii_case(&five_h.pool))?
        } else if is_gemini_window(five_h) {
            self.windows.iter().find(|window| window.window_mins == WEEKLY_MINS && is_gemini_window(window))?
        } else {
            self.windows.iter().find(|window| window.window_mins == WEEKLY_MINS)?
        };
        Some((five_h, weekly))
    }

    /// The one window a compact glance shows for an agent running `model`. It comes from the pool
    /// that model draws on, or the first pool listed when no window names it: a spent window
    /// when the pool has one, since nothing runs then, else its 5-hour window, else its weekly
    /// one, else its tightest.
    pub fn glance_window(&self, model: Option<&str>) -> Option<&QuotaWindow> {
        let named = model.and_then(|model| {
            self.windows
                .iter()
                .filter_map(|window| window.draws_on(model).map(|len| (len, window)))
                .max_by_key(|(len, _)| *len)
                .map(|(_, window)| window)
        });
        let pool = &named.or_else(|| self.windows.first())?.pool;
        let pooled = || self.windows.iter().filter(move |window| &window.pool == pool);
        let lowest_of =
            |mins: u64| pooled().filter(|window| window.window_mins == mins).min_by_key(|w| w.remaining_pct);
        pooled()
            .find(|window| window.remaining_pct == 0)
            .or_else(|| lowest_of(FIVE_HOUR_MINS))
            .or_else(|| lowest_of(WEEKLY_MINS))
            .or_else(|| pooled().min_by_key(|window| window.remaining_pct))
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

/// A way an agent signs in: a login of its own that runs in a terminal, so that Alton never holds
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

/// Whether `option` represents a provider's model selector.
pub fn is_model_option(option: &AgentOption) -> bool {
    option.category.eq_ignore_ascii_case("model")
        || option.id.eq_ignore_ascii_case("model")
        || option.name.eq_ignore_ascii_case("model")
}

/// Whether `option` represents a provider's reasoning / thought-level / effort selector.
pub fn is_effort_option(option: &AgentOption) -> bool {
    let cat = option.category.to_ascii_lowercase();
    let id = option.id.to_ascii_lowercase();
    let name = option.name.to_ascii_lowercase();
    cat == "thought_level"
        || cat == "reasoning"
        || cat == "effort"
        || id.contains("thought")
        || id.contains("reason")
        || id.contains("effort")
        || id.contains("think")
        || name.contains("reason")
        || name.contains("thought")
        || name.contains("effort")
        || name.contains("think")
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

/// Resolves the host's default model display name for an agent's cached `options`.
pub fn default_model_name(options: &[AgentOption]) -> String {
    options.iter().find(|o| is_model_option(o)).map(|o| active_option_name(o, &[])).unwrap_or_default()
}

/// Resolves the display name of an optional model/effort override `wanted` against `options`,
/// falling back to the raw trimmed string if the provider has not cached that choice.
pub fn resolve_option_display_name(
    options: &[AgentOption],
    predicate: impl Fn(&AgentOption) -> bool,
    wanted: Option<&str>,
) -> String {
    let Some(raw) = wanted.map(str::trim).filter(|s| !s.is_empty()) else {
        return String::new();
    };
    options
        .iter()
        .find(|o| predicate(o))
        .and_then(|opt| match_option_choice(opt, raw))
        .map(|choice| choice.name.clone())
        .unwrap_or_else(|| raw.to_owned())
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
    #[serde(default)]
    pub build: String,
    #[serde(default)]
    pub system: String,
    #[serde(default)]
    pub home: String,
    #[serde(default)]
    pub unasked: bool,
    /// What Alton tells each agent it starts here, piece by piece: none from a host too old to say.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub instructions: Vec<Instruction>,
    /// The person's own words, told each agent after Alton's.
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
    /// Ordered list of agent IDs to try on failover. Empty means any installed healthy agent in
    /// default order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failover_order: Vec<String>,
    /// Whether sessions the person starts in an agent's own app (Claude Code or Codex, in a
    /// terminal or their desktop apps) keep coming into Alton once they go quiet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bring_in_new: bool,
    /// How far bringing sessions in from the agents' own apps has come, while it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bringing: Option<Bringing>,
    /// Configured `@role` sidecars advertised by this host (seeded with Reviewer and Brainstormer).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<RoleOffer>,
    /// Whether this host supports the plugin system (`false` when talking to an older host).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_plugins: bool,
    /// Installed host plugins and their commands, context sources, config schemas, and scorecards.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<crate::PluginSummary>,
    /// Whether GitHub integration (sidebar entry, PR/CI chips, background polling, and GitHub agent prompts)
    /// is turned off on this host.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub github_disabled: bool,
    /// Cross-device LWW sync snapshot for portable user configuration (roles + instructions).
    /// `None` when talking to an older host that does not support config sync yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_config: Option<SharedConfig>,
    /// When `unasked` auto-allow is on, whether agent-started sessions requesting a non-default
    /// model or option still pause at the approval card for review or swap.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub errand_defaults_only: bool,
    /// Whether `Auto` agent source prefers Alton's managed copy over globally installed agents on PATH.
    /// Defaults to `false` (global installs are preferred by default).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub prefer_managed_agents: bool,
    /// Static hardware, OS, and coarse capability summary for this host machine.
    #[serde(default, skip_serializing_if = "MachineInfo::is_empty")]
    pub machine: MachineInfo,
    /// Outbound proxy configuration for this host (system, none, or custom URL + bypass list).
    #[serde(default, skip_serializing_if = "ProxySettings::is_default")]
    pub proxy: ProxySettings,
}

impl HostSettings {
    /// Whether `Auto` agent source prioritizes globally installed agents on PATH over Alton's managed copy.
    pub fn prefers_global_agents(&self) -> bool {
        !self.prefer_managed_agents
    }
}

/// System Tailscale status observed on a host.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TailscaleStatus {
    /// Whether Tailscale appears to be installed on this computer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub installed: bool,
    /// Whether Tailscale is currently connected and routing traffic.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub running: bool,
    /// Tailscale IP addresses assigned to this computer (IPv4 `100.64.0.0/10` / IPv6 `fd7a:115c:a1e0::/48`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ips: Vec<String>,
    /// MagicDNS hostname without a trailing dot (e.g. `rockypc.tail1234.ts.net`), when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dns_name: Option<String>,
    /// Tailnet display name (e.g. `example.ts.net`), when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailnet_name: Option<String>,
}

impl TailscaleStatus {
    pub fn is_empty(&self) -> bool {
        !self.installed
            && !self.running
            && self.ips.is_empty()
            && self.dns_name.is_none()
            && self.tailnet_name.is_none()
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
    pub fn summary(&self) -> String {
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

/// A folder where an agent's own app kept sessions Alton does not have yet.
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
    /// The id of the agent that takes them up again in Alton, and its name.
    pub agent: String,
    pub name: String,
    pub sessions: u32,
}

/// One piece of what Alton tells each agent it starts on a host, after the agent's own system
/// prompt.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Instruction {
    pub id: String,
    pub name: String,
    /// The sessions it is told to, when not every one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub goes_to: String,
    /// Alton's own words.
    #[serde(default)]
    pub altons: String,
    /// What the person put in their place; `None` while they keep Alton's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yours: Option<String>,
    /// Whether the person may turn it off or put their own words in its place: not in what says
    /// how Alton works.
    #[serde(default)]
    pub changeable: bool,
    /// The person turned it off, so agents are told nothing of it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
    /// The person removed this template from their list; agents are told nothing of it until
    /// restored.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
    /// Alton's words for it changed since the person put theirs in its place.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub moved: bool,
}

fn is_zero(ms: &u64) -> bool {
    *ms == 0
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
        assert_eq!(AgentSource::parse("alton"), Some(AgentSource::Managed));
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

    #[test]
    fn summary_window_pair_returns_five_hour_and_weekly_from_same_pool() {
        let codex = AgentQuota {
            windows: vec![
                window("5h", "", &[], 100, 300),
                window("7d", "", &[], 60, 10_080),
                window("7d_extra", "", &[], 40, 10_080),
            ],
            ..AgentQuota::default()
        };
        let pair = codex.summary_window_pair().map(|(a, b)| (a.id.as_str(), b.id.as_str()));
        assert_eq!(pair, Some(("5h", "7d")));

        let agy = AgentQuota {
            windows: vec![
                window("claude-5h", "Claude/GPT", &[], 10, 300),
                window("claude-7d", "Claude/GPT", &[], 20, 10_080),
                window("gemini-5h", "Gemini", &[], 85, 300),
                window("gemini-7d", "Gemini", &[], 70, 10_080),
            ],
            ..AgentQuota::default()
        };
        let pair = agy.summary_window_pair().map(|(a, b)| (a.id.as_str(), b.id.as_str()));
        assert_eq!(pair, Some(("gemini-5h", "gemini-7d")));

        let mismatched_pool = AgentQuota {
            windows: vec![
                window("gemini-5h", "Gemini", &[], 85, 300),
                window("claude-7d", "Claude/GPT", &[], 20, 10_080),
            ],
            ..AgentQuota::default()
        };
        assert_eq!(mismatched_pool.summary_window_pair(), None);

        let five_h_only = AgentQuota { windows: vec![window("5h", "", &[], 80, 300)], ..AgentQuota::default() };
        assert_eq!(five_h_only.summary_window_pair(), None);

        let weekly_only = AgentQuota { windows: vec![window("7d", "", &[], 60, 10_080)], ..AgentQuota::default() };
        assert_eq!(weekly_only.summary_window_pair(), None);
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
}

// `@role` sidecars: what each role is, as the host keeps and offers it.

/// Permission level enforced for a role sidecar session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleAccess {
    /// Deterministic read-only mode: file reads, search, and read-only git commands are allowed;
    /// edits, file writes, and mutating commands are denied.
    #[default]
    ReadOnly,
    /// Full workspace permissions matching a normal session.
    Workspace,
}

impl RoleAccess {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Workspace => "workspace",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "read_only" | "read-only" | "readonly" | "ro" => Some(Self::ReadOnly),
            "workspace" | "rw" | "write" => Some(Self::Workspace),
            _ => None,
        }
    }
}

/// Curated context packed for a role sidecar when invoked from a parent session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleContextMode {
    /// Parent's opening/latest goal plus current git status and diff.
    #[default]
    DiffAndGoal,
    /// Project/worktree folders and the user's prompt only (ideal for pre-start brainstorming).
    RepoOnly,
    /// Bounded recent transcript summary from the parent session.
    RecentSummary,
}

impl RoleContextMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DiffAndGoal => "diff_and_goal",
            Self::RepoOnly => "repo_only",
            Self::RecentSummary => "recent_summary",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "diff_and_goal" | "diff-and-goal" | "diff" => Some(Self::DiffAndGoal),
            "repo_only" | "repo-only" | "repo" => Some(Self::RepoOnly),
            "recent_summary" | "recent-summary" | "summary" => Some(Self::RecentSummary),
            _ => None,
        }
    }
}

/// What in a session may set a role going on its own: a turn that changed files, or a plan the
/// agent put forward. (`on_ci_fail` is kept for later and fires nothing yet.)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleHookEvent {
    AfterTurnWithChanges,
    OnPlanProposal,
    OnCiFail,
}

/// How a role hook reacts when its event fires.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleHookMode {
    #[default]
    Off,
    Offer,
    Auto,
}

impl RoleHookEvent {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AfterTurnWithChanges => "after_turn_with_changes",
            Self::OnPlanProposal => "on_plan_proposal",
            Self::OnCiFail => "on_ci_fail",
        }
    }

    /// Reads an event as `altond role set --hook` writes it.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "after_turn_with_changes" | "after_turn" | "changes" => Some(Self::AfterTurnWithChanges),
            "on_plan_proposal" | "plan" => Some(Self::OnPlanProposal),
            "on_ci_fail" | "ci" => Some(Self::OnCiFail),
            _ => None,
        }
    }
}

impl RoleHookMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "off" => Some(Self::Off),
            "offer" => Some(Self::Offer),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }
}

/// When a role sets itself going: on `event`, offering a one-tap run or running at once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleHook {
    pub event: RoleHookEvent,
    #[serde(default)]
    pub mode: RoleHookMode,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub min_changed_lines: u32,
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

/// Persisted configuration for one `@role` stored in `<ALTON_HOME>/roles.json`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RoleSpec {
    /// Human-readable name (e.g. `"Reviewer"`, `"Brainstormer"`).
    #[serde(default)]
    pub label: String,
    /// Built-in agent ID or Agent Profile ID (e.g. `"codex-acp"`). `None` guides the user to pick one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Optional model override for the pinned `agent` (choice `value` or display name).
    /// `None` follows the provider's default model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional reasoning/effort override for the pinned `agent` (choice `value` or display name).
    /// `None` follows the provider's default effort.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Permission boundary enforced by Alton's ACP guard.
    #[serde(default)]
    pub access: RoleAccess,
    /// Context automatically packed from the parent session when invoked.
    #[serde(default)]
    pub context_mode: RoleContextMode,
    /// Role-specific instructions appended to Alton's system prompt.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub system_prompt: String,
    /// Default prompt used when the user submits a bare `@role` with no extra text.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub default_ask: String,
    /// Extra Alton MCP tool names hidden for this role.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_tools: Vec<String>,
    /// Optional lifecycle hook triggers (schema reserved in Phase 1; executed in Phase 1.5).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hooks: Vec<RoleHook>,
}

/// Action requested by an agent proposing a `@role` configuration change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleConfigAction {
    Save,
    Delete,
}

/// How a `RoleConfigProposal` sets a role's provider when present.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleAgentChoice {
    Auto,
    Agent(String),
}

/// How a `RoleConfigProposal` sets a role's optional model or effort override when present.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleOptionChoice {
    Default,
    Value(String),
}

/// Proposed creation, partial update, or deletion of a `@role` in `<ALTON_HOME>/roles.json`,
/// gated by a one-tap confirmation card before persisting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleConfigProposal {
    pub action: RoleConfigAction,
    pub handle: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<RoleAgentChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<RoleOptionChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<RoleOptionChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<RoleAccess>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_mode: Option<RoleContextMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_ask: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hooks: Option<Vec<RoleHook>>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
}

/// One resolved `@role` advertised to clients inside `HostSettings.roles`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RoleOffer {
    pub handle: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Resolved display name of `agent`, empty if unconfigured or unavailable.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_name: String,
    /// Optional model override (option choice `value` or display name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Resolved display name of `model`, empty when following provider default.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model_name: String,
    /// Optional reasoning/effort override (option choice `value` or display name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Resolved display name of `effort`, empty when following provider default.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effort_name: String,
    /// Whether `agent` is configured, installed, and enabled on this host.
    #[serde(default)]
    pub ready: bool,
    #[serde(default)]
    pub access: RoleAccess,
    #[serde(default)]
    pub context_mode: RoleContextMode,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub system_prompt: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub default_ask: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hooks: Vec<RoleHook>,
}

impl RoleSpec {
    /// How this role answers `event`: off unless a hook says otherwise.
    pub fn hook_mode(&self, event: RoleHookEvent) -> RoleHookMode {
        self.hooks.iter().find(|hook| hook.event == event).map_or(RoleHookMode::Off, |hook| hook.mode)
    }

    /// Sets how this role answers `event`, keeping the hook's other settings; off drops the hook.
    pub fn set_hook(&mut self, event: RoleHookEvent, mode: RoleHookMode) {
        match self.hooks.iter_mut().find(|hook| hook.event == event) {
            _ if mode == RoleHookMode::Off => self.hooks.retain(|hook| hook.event != event),
            Some(hook) => hook.mode = mode,
            None => self.hooks.push(RoleHook { event, mode, min_changed_lines: 0 }),
        }
    }

    /// Minimum changed lines required before `event` fires (0 means any change).
    pub fn hook_min_changed_lines(&self, event: RoleHookEvent) -> u32 {
        self.hooks.iter().find(|hook| hook.event == event).map_or(0, |hook| hook.min_changed_lines)
    }

    /// Updates `min_changed_lines` on an active hook for `event`.
    pub fn set_hook_min_changed_lines(&mut self, event: RoleHookEvent, lines: u32) {
        if let Some(hook) = self.hooks.iter_mut().find(|hook| hook.event == event) {
            hook.min_changed_lines = lines;
        }
    }
}

impl RoleOffer {
    pub fn to_spec(&self) -> RoleSpec {
        RoleSpec {
            label: self.label.clone(),
            agent: self.agent.clone(),
            model: self.model.clone(),
            effort: self.effort.clone(),
            access: self.access,
            context_mode: self.context_mode,
            system_prompt: self.system_prompt.clone(),
            default_ask: self.default_ask.clone(),
            disabled_tools: self.disabled_tools.clone(),
            hooks: self.hooks.clone(),
        }
    }
}

fn is_reserved_or_session_handle(handle: &str) -> bool {
    if matches!(handle, "all" | "here" | "main" | "auto" | "custom") {
        return true;
    }
    handle.strip_prefix('w').is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

/// Validates a `@role` handle: 1–32 lowercase ASCII chars starting with a letter, avoiding
/// session-id collisions (`w12`) and reserved handles.
pub fn valid_role_handle(handle: &str) -> bool {
    if handle.is_empty() || handle.len() > 32 {
        return false;
    }
    let bytes = handle.as_bytes();
    bytes[0].is_ascii_lowercase()
        && bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
        && !is_reserved_or_session_handle(handle)
}

fn make_role_template(
    handle: &str,
    label: &str,
    context_mode: RoleContextMode,
    system_prompt: &str,
    default_ask: &str,
    hooks: Vec<RoleHook>,
) -> (String, RoleSpec) {
    (
        handle.to_owned(),
        RoleSpec {
            label: label.to_owned(),
            agent: None,
            model: None,
            effort: None,
            access: RoleAccess::ReadOnly,
            context_mode,
            system_prompt: system_prompt.to_owned(),
            default_ask: default_ask.to_owned(),
            disabled_tools: Vec::new(),
            hooks,
        },
    )
}

/// Seed templates offered on first run and in Settings ("Restore defaults").
pub fn built_in_role_templates() -> Vec<(String, RoleSpec)> {
    vec![
        make_role_template(
            "reviewer",
            "Reviewer",
            RoleContextMode::DiffAndGoal,
            "You are an independent code reviewer inspecting changes in this workspace alongside \
             the main builder session. Stay read-only: never attempt to edit files or commit. \
             Focus on correctness bugs, race conditions, security or data-loss risks, edge cases, \
             and regressions. Group findings clearly by severity (Blockers, Suggestions, Nits) \
             with exact file paths and line numbers, and keep feedback concise and actionable.",
            "Review the current changes for bugs, edge cases, and regressions.",
            Vec::new(),
        ),
        make_role_template(
            "brainstormer",
            "Brainstormer",
            RoleContextMode::RepoOnly,
            "You are a collaborative design and architecture partner brainstorming alongside the \
             main session. Stay read-only: inspect the codebase to ground your ideas, never edit \
             files. Surface 2–3 concrete options with trade-offs, key risks, and open questions, \
             and end with a crisp, copy-ready recommendation the main session can implement.",
            "Brainstorm approaches, trade-offs, and open questions before implementation.",
            Vec::new(),
        ),
        make_role_template(
            "debugger",
            "Debugger",
            RoleContextMode::DiffAndGoal,
            "You are a read-only root-cause debugger investigating failing CI checks, test failures, \
             and regressions alongside the main builder session. Never attempt to edit files or run \
             mutating commands. Pinpoint the exact failing assertion or error, trace it to the \
             responsible code path with file paths and line numbers, and end with a concise fix \
             hypothesis the main session can apply.",
            "Diagnose the failing check or bug and identify the root cause.",
            vec![RoleHook { event: RoleHookEvent::OnCiFail, mode: RoleHookMode::Offer, min_changed_lines: 0 }],
        ),
    ]
}

/// Optional non-default role templates (currently empty now that `@debugger` is built-in).
pub fn optional_role_templates() -> Vec<(String, RoleSpec)> {
    Vec::new()
}

/// One synced `@role` entry with LWW timestamp and tombstone (`spec: None` = deleted).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RoleSyncEntry {
    /// Milliseconds since Unix epoch when this handle was last edited or deleted.
    /// Built-in seeded defaults start at `0` so any real edit or deletion on another device wins.
    #[serde(default)]
    pub updated_ms: u64,
    /// `Some(spec)` when active, `None` when deleted (tombstone).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec: Option<RoleSpec>,
}

/// Synced LWW state of one changeable Alton instruction piece.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SyncedPiece {
    /// Milliseconds since Unix epoch when this piece was last changed. `0` means untouched default.
    #[serde(default)]
    pub updated_ms: u64,
    /// The person's replacement words, or `None` when using Alton's words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yours: Option<String>,
    /// Alton's words at the time `yours` was written (used for `moved` detection).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub from: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
}

/// Synced LWW text value (used for the person's own global instructions).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SyncedText {
    /// Milliseconds since Unix epoch when this text was last changed. `0` means untouched default.
    #[serde(default)]
    pub updated_ms: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
}

fn is_default_synced_text(v: &SyncedText) -> bool {
    v.updated_ms == 0 && v.text.is_empty()
}

/// Portable cross-device LWW sync snapshot for user settings (roles + instructions).
///
/// Merging two `SharedConfig` values is commutative, associative, and idempotent:
/// newer `updated_ms` wins per key, with a deterministic tie-breaker on equal timestamps.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SharedConfig {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub roles: BTreeMap<String, RoleSyncEntry>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub instructions: BTreeMap<String, SyncedPiece>,
    #[serde(default, skip_serializing_if = "is_default_synced_text")]
    pub own_words: SyncedText,
}

fn lww_wins<T: Serialize + PartialEq>(current_ms: u64, current: &T, incoming_ms: u64, incoming: &T) -> bool {
    if current == incoming {
        return false;
    }
    match incoming_ms.cmp(&current_ms) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => {
            // Deterministic tie-breaker so convergence is commutative even on identical timestamps.
            let a = serde_json::to_string(current).unwrap_or_default();
            let b = serde_json::to_string(incoming).unwrap_or_default();
            b > a
        }
    }
}

fn is_active_role_entry(handle: &str, entry: &RoleSyncEntry) -> bool {
    valid_role_handle(handle) && (entry.updated_ms > 0 || entry.spec.is_some())
}

fn is_active_instruction_piece(id: &str, piece: &SyncedPiece) -> bool {
    !id.trim().is_empty() && (piece.updated_ms > 0 || piece.yours.is_some() || piece.off || piece.deleted)
}

impl SharedConfig {
    /// Clamps any future-skewed LWW timestamps to `max_ms` so a misconfigured device clock cannot
    /// permanently freeze future edits on other devices.
    pub fn clamp_timestamps(&mut self, max_ms: u64) {
        for entry in self.roles.values_mut() {
            entry.updated_ms = entry.updated_ms.min(max_ms);
        }
        for piece in self.instructions.values_mut() {
            piece.updated_ms = piece.updated_ms.min(max_ms);
        }
        self.own_words.updated_ms = self.own_words.updated_ms.min(max_ms);
    }

    fn prune_inert(&mut self) -> bool {
        let before_roles_len = self.roles.len();
        self.roles.retain(|h, e| is_active_role_entry(h, e));
        let before_inst_len = self.instructions.len();
        self.instructions.retain(|id, p| is_active_instruction_piece(id, p));
        self.roles.len() != before_roles_len || self.instructions.len() != before_inst_len
    }

    fn merge_roles(&mut self, incoming: &BTreeMap<String, RoleSyncEntry>) -> bool {
        let mut changed = false;
        for (raw_handle, incoming_entry) in incoming {
            let handle = raw_handle.trim().to_ascii_lowercase();
            if !valid_role_handle(&handle) {
                continue;
            }
            match self.roles.get(&handle) {
                None if incoming_entry.updated_ms > 0 || incoming_entry.spec.is_some() => {
                    self.roles.insert(handle, incoming_entry.clone());
                    changed = true;
                }
                Some(current) if lww_wins(current.updated_ms, current, incoming_entry.updated_ms, incoming_entry) => {
                    self.roles.insert(handle, incoming_entry.clone());
                    changed = true;
                }
                _ => {}
            }
        }
        changed
    }

    fn merge_instructions(&mut self, incoming: &BTreeMap<String, SyncedPiece>) -> bool {
        let mut changed = false;
        for (id, incoming_piece) in incoming {
            if id.trim().is_empty() {
                continue;
            }
            match self.instructions.get(id) {
                None if is_active_instruction_piece(id, incoming_piece) => {
                    self.instructions.insert(id.clone(), incoming_piece.clone());
                    changed = true;
                }
                Some(current) if lww_wins(current.updated_ms, current, incoming_piece.updated_ms, incoming_piece) => {
                    self.instructions.insert(id.clone(), incoming_piece.clone());
                    changed = true;
                }
                _ => {}
            }
        }
        changed
    }

    /// Merges `incoming` into `self` using per-entry LWW rules.
    /// Returns `true` if `self` changed.
    pub fn merge(&mut self, incoming: &SharedConfig) -> bool {
        let mut changed = self.prune_inert();
        changed |= self.merge_roles(&incoming.roles);
        changed |= self.merge_instructions(&incoming.instructions);
        if lww_wins(self.own_words.updated_ms, &self.own_words, incoming.own_words.updated_ms, &incoming.own_words) {
            self.own_words = incoming.own_words.clone();
            changed = true;
        }
        changed
    }
}

#[cfg(test)]
mod role_tests {
    use super::*;

    #[test]
    fn validates_role_handles_and_rejects_session_id_collisions() {
        assert!(valid_role_handle("reviewer"));
        assert!(valid_role_handle("brainstormer"));
        assert!(valid_role_handle("sec_audit-2"));
        assert!(!valid_role_handle(""));
        assert!(!valid_role_handle("Reviewer"));
        assert!(!valid_role_handle("1rev"));
        assert!(!valid_role_handle("w1"));
        assert!(!valid_role_handle("w420"));
        assert!(!valid_role_handle("main"));
        assert!(!valid_role_handle("all"));
        assert!(valid_role_handle("worker"));
    }

    #[test]
    fn built_in_templates_are_valid_and_read_only() {
        let templates = built_in_role_templates();
        assert_eq!(templates.len(), 3);
        assert!(templates.iter().any(|(h, _)| h == "debugger"));
        for (handle, spec) in templates.into_iter().chain(optional_role_templates()) {
            assert!(valid_role_handle(&handle));
            assert_eq!(spec.access, RoleAccess::ReadOnly);
            assert!(spec.agent.is_none());
            assert!(!spec.system_prompt.is_empty());
            assert!(!spec.default_ask.is_empty());
        }
    }

    #[test]
    fn shared_config_lww_merge_is_commutative_idempotent_and_handles_tombstones() {
        let rev_seed = RoleSpec { label: "Reviewer".into(), ..RoleSpec::default() };
        let rev_edited =
            RoleSpec { label: "Strict Reviewer".into(), agent: Some("codex-acp".into()), ..RoleSpec::default() };
        let sec = RoleSpec { label: "Security".into(), ..RoleSpec::default() };

        let mut mac = SharedConfig::default();
        mac.roles.insert("reviewer".into(), RoleSyncEntry { updated_ms: 2_000, spec: Some(rev_edited.clone()) });
        mac.roles.insert("brainstormer".into(), RoleSyncEntry { updated_ms: 3_000, spec: None }); // deleted on Mac
        mac.roles.insert("security".into(), RoleSyncEntry { updated_ms: 4_000, spec: Some(sec.clone()) });
        mac.instructions.insert(
            "tidying".into(),
            SyncedPiece {
                updated_ms: 2_500,
                yours: Some("Keep branches.".into()),
                from: "orig".into(),
                off: false,
                deleted: false,
            },
        );
        mac.own_words = SyncedText { updated_ms: 1_500, text: "Answer in French.".into() };

        let mut pc = SharedConfig::default();
        pc.roles.insert("reviewer".into(), RoleSyncEntry { updated_ms: 0, spec: Some(rev_seed.clone()) });
        pc.roles.insert("brainstormer".into(), RoleSyncEntry { updated_ms: 0, spec: Some(rev_seed) });
        pc.instructions.insert(
            "pictures".into(),
            SyncedPiece { updated_ms: 5_000, yours: None, from: String::new(), off: true, deleted: false },
        );
        pc.own_words = SyncedText { updated_ms: 2_000, text: String::new() }; // cleared later on PC

        let mut mac_then_pc = mac.clone();
        assert!(mac_then_pc.merge(&pc));
        assert!(!mac_then_pc.merge(&pc), "merge must be idempotent");

        let mut pc_then_mac = pc.clone();
        assert!(pc_then_mac.merge(&mac));
        assert!(!pc_then_mac.merge(&mac), "merge must be idempotent");

        assert_eq!(mac_then_pc, pc_then_mac, "merge must be commutative");
        assert_eq!(mac_then_pc.roles["reviewer"].spec.as_ref(), Some(&rev_edited));
        assert_eq!(mac_then_pc.roles["brainstormer"].spec, None, "deletion tombstone must beat seed");
        assert_eq!(mac_then_pc.roles["security"].spec.as_ref(), Some(&sec));
        assert_eq!(mac_then_pc.instructions["tidying"].yours.as_deref(), Some("Keep branches."));
        assert!(mac_then_pc.instructions["pictures"].off);
        assert_eq!(mac_then_pc.own_words.text, "", "later clearing of own_words must beat earlier text");
        assert_eq!(mac_then_pc.own_words.updated_ms, 2_000);

        // Restoring brainstormer later (t=6000) beats the earlier tombstone (t=3000).
        let mut restore = SharedConfig::default();
        restore.roles.insert("brainstormer".into(), RoleSyncEntry { updated_ms: 6_000, spec: Some(sec.clone()) });
        assert!(mac_then_pc.merge(&restore));
        assert_eq!(mac_then_pc.roles["brainstormer"].spec.as_ref(), Some(&sec));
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
}
