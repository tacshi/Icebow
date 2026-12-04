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
    /// Whether it could open a session the last time Gannet heard from it: `Some(false)` once it
    /// said it must be signed in first, `None` until Gannet knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_in: Option<bool>,
    /// Who it is signed in as, as it says: an email and a plan, or how it signed in.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub account: String,
    /// The ways it signs in, each its own login, run in a terminal of Gannet's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sign_ins: Vec<SignIn>,
    /// Current quota windows, reset timers, and reset tickets for this agent, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota: Option<AgentQuota>,
    /// Whether the person turned this agent off in Gannet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
    /// Whether this agent supports signing out from Gannet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_sign_out: bool,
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

    /// Windows to surface in the collapsed quota strip:
    /// all 5-hour windows (`window_mins == 300`) when any exist, otherwise
    /// all weekly windows (`window_mins == 10_080`) when any exist, otherwise
    /// the single binding window (if any).
    pub fn summary_windows(&self) -> Vec<&QuotaWindow> {
        let five_hour: Vec<&QuotaWindow> =
            self.windows.iter().filter(|window| window.window_mins == FIVE_HOUR_MINS).collect();
        if !five_hour.is_empty() {
            return five_hour;
        }
        let weekly: Vec<&QuotaWindow> =
            self.windows.iter().filter(|window| window.window_mins == WEEKLY_MINS).collect();
        if !weekly.is_empty() {
            return weekly;
        }
        self.binding_window().into_iter().collect()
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

/// A way an agent signs in: a login of its own that runs in a terminal, so that Gannet never holds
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
    #[serde(default)]
    pub build: String,
    #[serde(default)]
    pub system: String,
    #[serde(default)]
    pub home: String,
    #[serde(default)]
    pub unasked: bool,
    /// What Gannet tells each agent it starts here, piece by piece: none from a host too old to say.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub instructions: Vec<Instruction>,
    /// The person's own words, told each agent after Gannet's.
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
    /// terminal or their desktop apps) keep coming into Gannet once they go quiet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bring_in_new: bool,
    /// How far bringing sessions in from the agents' own apps has come, while it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bringing: Option<Bringing>,
}

/// How far bringing sessions in has come: `done` of `of`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Bringing {
    pub done: u32,
    pub of: u32,
}

/// A folder where an agent's own app kept sessions Gannet does not have yet.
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
    /// The id of the agent that takes them up again in Gannet, and its name.
    pub agent: String,
    pub name: String,
    pub sessions: u32,
}

/// One piece of what Gannet tells each agent it starts on a host, after the agent's own system
/// prompt.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Instruction {
    pub id: String,
    pub name: String,
    /// The sessions it is told to, when not every one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub goes_to: String,
    /// Gannet's own words.
    #[serde(default)]
    pub gannets: String,
    /// What the person put in their place; `None` while they keep Gannet's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yours: Option<String>,
    /// Whether the person may turn it off or put their own words in its place: not in what says
    /// how Gannet works.
    #[serde(default)]
    pub changeable: bool,
    /// The person turned it off, so agents are told nothing of it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
    /// The person removed this template from their list; agents are told nothing of it until
    /// restored.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
    /// Gannet's words for it changed since the person put theirs in its place.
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
    fn summary_windows_prefers_all_five_hour_then_weekly_then_binding() {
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
        assert_eq!(single_5h.summary_windows().iter().map(|w| w.id.as_str()).collect::<Vec<_>>(), vec!["5h"]);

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
        assert_eq!(
            multi_5h.summary_windows().iter().map(|w| w.id.as_str()).collect::<Vec<_>>(),
            vec!["gemini-5h", "claude-5h"]
        );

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
        assert_eq!(weekly_only.summary_windows().iter().map(|w| w.id.as_str()).collect::<Vec<_>>(), vec!["7d"]);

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
        assert_eq!(
            session_fallback.summary_windows().iter().map(|w| w.id.as_str()).collect::<Vec<_>>(),
            vec!["session"]
        );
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
