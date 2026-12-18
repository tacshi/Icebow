//! This host's settings and the agents it may start: which one takes a session, what each offers
//! to choose, and asking, installing and updating them.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ffi::OsStr,
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
    time::{SystemTime, UNIX_EPOCH},
};

use tokio::sync::Notify;

use anyhow::{Result, bail};
use icebow_proto::{
    AGENT_AUTO, AGENT_CUSTOM, AgentCommand, AgentOffer, AgentOption, AgentSource, Cells, Event, HostId, HostSettings,
    KeepAwake, MAX_PINNED_DOCK_ITEMS, MachineInfo, OptionKind, ProxyMode, ProxySettings, SessionId, SessionState,
    SharedConfig, Shell, SyncedAgentPrefs, SyncedBool, SyncedPiece, SyncedStringList, SyncedText, SyncedU64,
    THIS_COMPUTER, TailscaleLoginRequest, TaskState, provider_handles, valid_plugin_id, valid_plugin_tool_name,
};

mod told;

pub(super) use told::Has;

use super::{
    devices::Pairing,
    plugins::HostConnectors,
    shared::{Change, NAME, Screen, Settings, Shared},
};
use crate::{
    agent::{self, Account, AgentPrefs, Agents, Login, TerminalLogin, routing},
    files::forge::ForgeConnections,
    machine::{
        sleep::WakeLock,
        terminals::{self, Terminals},
    },
    projects,
    store::Store,
};

const RELAYS: &str = "relays";
const TAILSCALE_EMBEDDED: &str = "tailscale_embedded";
const TAILSCALE_LOGIN: &str = "tailscale_login";
const TAILSCALE_LOGOUT: &str = "tailscale_logout";
const PROXY: &str = "proxy";
const PROXY_MODE: &str = "proxy_mode";
const PROXY_URL: &str = "proxy_url";
const PROXY_NO_PROXY: &str = "proxy_no_proxy";
const AGENT: &str = "agent";
const AGENT_AT: &str = "agent-at";
/// Synced default agent id kept when the chosen provider is not installed/enabled on this host.
const AGENT_SYNCED: &str = "agent-synced";
const COMMAND: &str = "command";
const GUARDIAN: &str = "guardian";
const GUARDIAN_AT: &str = "guardian-at";
const KEEP_AWAKE: &str = "keep_awake";
const ALLOW_TUNNELS: &str = "allow_tunnels";
const AUTO_FAILOVER: &str = "auto_failover";
const AUTO_FAILOVER_AT: &str = "auto-failover-at";
const FAILOVER_ORDER: &str = "failover_order";
const FAILOVER_ORDER_AT: &str = "failover-order-at";
const COMPACT_AT: &str = "compact_at";
const COMPACT_AT_TS: &str = "compact-at-ts";
const PINNED_DOCK: &str = "pinned_dock";
const PINNED_DOCK_AT: &str = "pinned-dock-at";
const OPTION_AT: &str = "option-at:";
const MAX_SYNCED_OPTION_BYTES: usize = 256;
const BRING_IN_NEW: &str = "bring_in_new";
const ERRAND_DEFAULTS_ONLY: &str = "errand-defaults-only";
const PREFER_GLOBAL_AGENTS: &str = "prefer_global_agents";
const MACHINE_NOTE: &str = "machine_note";
const MACHINE_NOTE_MAX: usize = 200;
pub(super) const GITHUB: &str = "github";

/// Whether GitHub integration is enabled on this host (on by default).
pub(super) fn github_enabled(shared: &Shared) -> bool {
    Settings::read(shared, |s| s.get(GITHUB)).ok().flatten().is_none_or(|v| v != "false" && v != "0" && v != "off")
}
/// The person's words in place of a piece of what Icebow tells agents, by its id.
const INSTRUCTION: &str = "instruction:";
/// A piece of what Icebow tells agents that the person turned off, by its id.
const INSTRUCTION_OFF: &str = "instruction-off:";
/// A template piece of what Icebow tells agents that the person removed, by its id.
const INSTRUCTION_DELETED: &str = "instruction-deleted:";
/// LWW timestamp (ms) for a changeable instruction piece, by its id.
const INSTRUCTION_AT: &str = "instruction-at:";
/// The person's own words, told agents after Icebow's.
const OWN_WORDS: &str = "own-words";
/// LWW timestamp (ms) for `own-words`.
const OWN_WORDS_AT: &str = "own-words-at";

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(1, |since| (since.as_millis() as u64).max(1))
}

fn bump_ms(prev: u64) -> u64 {
    now_ms().max(prev.saturating_add(1))
}

/// Clamps any future-skewed LWW timestamps to `max_ms` so a misconfigured device clock cannot
/// permanently freeze future edits on other devices.
fn clamp_timestamps(config: &mut SharedConfig, max_ms: u64) {
    for piece in config.instructions.values_mut() {
        piece.updated_ms = piece.updated_ms.min(max_ms);
    }
    config.own_words.updated_ms = config.own_words.updated_ms.min(max_ms);
    for forge in config.forges.values_mut() {
        forge.updated_ms = forge.updated_ms.min(max_ms);
    }
    for app in config.oauth_apps.values_mut() {
        app.updated_ms = app.updated_ms.min(max_ms);
    }
    for conn in config.connectors.values_mut() {
        conn.updated_ms = conn.updated_ms.min(max_ms);
    }
    for plugin in config.plugins.values_mut() {
        plugin.updated_ms = plugin.updated_ms.min(max_ms);
        plugin.purged_ms = plugin.purged_ms.min(max_ms);
        for cfg in plugin.config.values_mut() {
            cfg.updated_ms = cfg.updated_ms.min(max_ms);
        }
        for sec in plugin.secrets.values_mut() {
            sec.updated_ms = sec.updated_ms.min(max_ms);
        }
    }
    config.pinned_dock.updated_ms = config.pinned_dock.updated_ms.min(max_ms);
    config.agents.default_agent.updated_ms = config.agents.default_agent.updated_ms.min(max_ms);
    config.agents.auto_failover.updated_ms = config.agents.auto_failover.updated_ms.min(max_ms);
    config.agents.failover_order.updated_ms = config.agents.failover_order.updated_ms.min(max_ms);
    config.agents.compact_at.updated_ms = config.agents.compact_at.updated_ms.min(max_ms);
    config.agents.guardian.updated_ms = config.agents.guardian.updated_ms.min(max_ms);
    for opt in config.agents.options.values_mut() {
        opt.updated_ms = opt.updated_ms.min(max_ms);
    }
}

const HOST_NAME: usize = 40;

const OFFERS: &str = "offers:";
const COMMANDS: &str = "commands:";
const LOGINS: &str = "logins:";
const OPTION: &str = "option:";
const AGENT_DISABLED: &str = "agent-disabled:";
const AGENT_SOURCE: &str = "agent-source:";
const AGENT_PATH: &str = "agent-path:";

#[derive(Debug, Clone)]
enum Probe {
    Asking,
    Heard,
    /// It said it must be signed in first.
    SignedOut,
    Failed(String),
}

pub(super) struct Setup {
    shared: Arc<Shared>,
    forges: Arc<ForgeConnections>,
    connectors: Arc<HostConnectors>,
    pairing: Arc<Pairing>,
    given: Option<Vec<String>>,
    agents: Arc<Agents>,
    terminals: Arc<Terminals>,
    probes: Mutex<HashMap<String, Probe>>,
    /// Told each time an agent may have come to work again: a sign-in ended, or the person asked
    /// the agents again.
    signed: Notify,
    wake: WakeLock,
    /// How far bringing sessions in from the agents' own apps has come, while it does.
    bringing: Mutex<Option<icebow_proto::Bringing>>,
    plugins: std::sync::OnceLock<Arc<super::plugins::PluginManager>>,
    rex: std::sync::OnceLock<Arc<super::devices::RexBridge>>,
    /// Cached static hardware, OS, and coarse capability summary for this host.
    machine: Mutex<MachineInfo>,
    /// On-demand, cached sampler for live host resource metrics.
    resources: crate::machine::resources::ResourceSampler,
}

impl Setup {
    pub(super) fn new(
        shared: Arc<Shared>,
        forges: Arc<ForgeConnections>,
        connectors: Arc<HostConnectors>,
        pairing: Arc<Pairing>,
        given: Option<Vec<String>>,
        agents: Arc<Agents>,
        terminals: Arc<Terminals>,
    ) -> Arc<Self> {
        let probes = Mutex::new(HashMap::new());
        let fast_machine = crate::machine::info::detect_fast();
        let setup = Arc::new(Self {
            shared,
            forges,
            connectors,
            pairing,
            given,
            agents,
            terminals,
            probes,
            signed: Notify::new(),
            wake: WakeLock::new(),
            bringing: Mutex::new(None),
            plugins: std::sync::OnceLock::new(),
            rex: std::sync::OnceLock::new(),
            machine: Mutex::new(fast_machine),
            resources: crate::machine::resources::ResourceSampler::new(),
        });
        setup.sync_agent_prefs();
        setup.sync_proxy();
        let weak = Arc::downgrade(&setup);
        let _ = std::thread::Builder::new().name("icebow-machine-info".into()).spawn(move || {
            let Some(setup) = weak.upgrade() else { return };
            let mut snapshot = setup.machine.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if crate::machine::info::enrich(&mut snapshot) {
                *setup.machine.lock().unwrap_or_else(|e| e.into_inner()) = snapshot;
                setup.tell(Change::Settings);
            }
        });
        setup
    }

    pub(super) fn attach_plugins(&self, plugins: Arc<super::plugins::PluginManager>) {
        let _ = self.plugins.set(plugins);
    }

    pub(super) fn attach_rex(&self, rex: Arc<super::devices::RexBridge>) {
        let _ = self.rex.set(rex);
    }

    fn setting(&self, key: &str) -> Option<String> {
        Settings::read(&self.shared, |s| s.get(key)).ok().flatten()
    }

    fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        Settings::write(&self.shared, |s| s.set(key, value))
    }

    fn unset_setting(&self, key: &str) -> Result<()> {
        Settings::write(&self.shared, |s| s.unset(key))
    }

    fn prefer_global_agents(&self) -> bool {
        self.setting(PREFER_GLOBAL_AGENTS).is_none_or(|v| v != "false" && v != "0" && v != "off")
    }

    fn load_agent_prefs(&self) -> AgentPrefs {
        Settings::read(&self.shared, |s| {
            let prefer_global = s.get(PREFER_GLOBAL_AGENTS)?.is_none_or(|v| v != "false" && v != "0" && v != "off");
            let sources = s
                .under(AGENT_SOURCE)?
                .into_iter()
                .filter_map(|(key, val)| {
                    let id = key.strip_prefix(AGENT_SOURCE)?.to_owned();
                    let source = AgentSource::parse(&val)?;
                    (!source.is_auto()).then_some((id, source))
                })
                .collect();
            let custom_paths = s
                .under(AGENT_PATH)?
                .into_iter()
                .filter_map(|(key, val)| {
                    let id = key.strip_prefix(AGENT_PATH)?.to_owned();
                    let trimmed = val.trim();
                    (!trimmed.is_empty()).then(|| (id, trimmed.to_owned()))
                })
                .collect();
            Ok(AgentPrefs { prefer_global, sources, custom_paths })
        })
        .unwrap_or_default()
    }

    fn sync_agent_prefs(&self) {
        self.agents.set_prefs(self.load_agent_prefs());
    }

    fn store(&self) -> MutexGuard<'_, Store> {
        self.shared.store()
    }

    fn tell(&self, change: Change) {
        self.shared.tell(change);
    }

    pub(super) fn relays(&self) -> Option<String> {
        self.setting(RELAYS)
    }

    pub(super) fn set_relays(&self, relays: &str) -> Result<()> {
        let chosen = icebow_link::Relays::named(relays).map_err(anyhow::Error::msg)?;
        self.set_setting(RELAYS, chosen.name())?;
        self.pairing.notify_relays_changed();
        self.tell(Change::Settings);
        Ok(())
    }

    pub(super) fn proxy(&self) -> ProxySettings {
        Settings::read(&self.shared, |s| {
            let mode = s.get(PROXY_MODE)?.and_then(|v| ProxyMode::parse(&v)).unwrap_or_default();
            let url = s.get(PROXY_URL)?.unwrap_or_default();
            let no_proxy = s.get(PROXY_NO_PROXY)?.unwrap_or_default();
            Ok(ProxySettings { mode, url, no_proxy })
        })
        .unwrap_or_default()
    }

    fn sync_proxy(&self) {
        icebow_link::set_proxy(self.proxy());
    }

    fn save_proxy(&self, next: ProxySettings) -> Result<()> {
        let clean = next.normalized().map_err(anyhow::Error::msg)?;
        Settings::write(&self.shared, |s| {
            if clean.mode.is_system() {
                s.unset(PROXY_MODE)?;
            } else {
                s.set(PROXY_MODE, clean.mode.as_str())?;
            }
            if clean.url.is_empty() {
                s.unset(PROXY_URL)?;
            } else {
                s.set(PROXY_URL, &clean.url)?;
            }
            if clean.no_proxy.is_empty() {
                s.unset(PROXY_NO_PROXY)?;
            } else {
                s.set(PROXY_NO_PROXY, &clean.no_proxy)?;
            }
            Ok(())
        })?;
        if icebow_link::set_proxy(clean) {
            self.pairing.on_proxy_changed();
        }
        self.pairing.notify_relays_changed();
        self.tell(Change::Settings);
        Ok(())
    }

    fn set_proxy_value(&self, value: &str) -> Result<()> {
        if value.starts_with('{') {
            let parsed: ProxySettings =
                serde_json::from_str(value).map_err(|err| anyhow::anyhow!("Invalid proxy settings JSON: {err}"))?;
            return self.save_proxy(parsed);
        }
        let mut current = self.proxy();
        if let Some(mode) = ProxyMode::parse(value) {
            current.mode = mode;
            return self.save_proxy(current);
        }
        current.mode = ProxyMode::Custom;
        current.url = value.to_owned();
        self.save_proxy(current)
    }

    fn called(&self, command: &[String]) -> String {
        let line = command.join(" ");
        if let Some(known) = self.agents.called(&line) {
            return known;
        }
        let program = command.first().map(Path::new);
        let ran = |program: &Path| {
            let runs = |ending: &OsStr| ["exe", "cmd", "bat"].iter().any(|runs| ending.eq_ignore_ascii_case(runs));
            cfg!(windows) && program.extension().is_some_and(runs)
        };
        let name = program.and_then(|program| if ran(program) { program.file_stem() } else { program.file_name() });
        name.map_or(line, |name| name.to_string_lossy().into_owned())
    }

    fn choice(&self) -> String {
        self.setting(AGENT).unwrap_or_else(|| AGENT_AUTO.to_owned())
    }

    fn taking(&self) -> Option<(String, Vec<String>)> {
        self.taking_by(&self.choice())
    }

    pub(super) fn taking_for(&self, session: &SessionId) -> Option<(String, Vec<String>)> {
        self.taking_by(&self.choice_for(session))
    }

    /// Which agent a session takes: the one it was begun or switched to, else this host's.
    pub(super) fn choice_for(&self, session: &SessionId) -> String {
        let kept = self.store().agent_choice(session).ok().flatten();
        kept.unwrap_or_else(|| self.choice())
    }

    /// Who is signed in to the agent a session takes, asked now, when it is one that says.
    pub(super) async fn account(&self, choice: &str) -> Option<Account> {
        self.agents.account(choice).await
    }

    /// Waits until an agent may have come to work again.
    pub(super) async fn signed_in_again(&self) {
        self.signed.notified().await;
    }

    fn disabled_agents(&self) -> HashSet<String> {
        Settings::read(&self.shared, |s| s.under(AGENT_DISABLED))
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(key, val)| {
                (val == "true" || val == "1").then_some(key)?.strip_prefix(AGENT_DISABLED).map(str::to_owned)
            })
            .collect()
    }

    fn is_disabled(&self, id: &str) -> bool {
        self.setting(&format!("{AGENT_DISABLED}{id}")).is_some_and(|val| val == "true" || val == "1")
    }

    pub(super) fn profile(&self, id: &str) -> Option<agent::profiles::ResolvedProfile> {
        if let Some(resolved) = agent::profiles::load(self.shared.home())
            .ok()
            .and_then(|file| file.resolve(id, |base| self.agents.start(base)).ok().flatten())
        {
            return Some(resolved);
        }
        let plugins = self.plugins.get()?;
        let disabled = self.disabled_agents();
        plugins.provider_entries(&disabled).into_iter().find(|p| p.offer.id == id).map(|entry| {
            agent::profiles::ResolvedProfile {
                id: entry.offer.id,
                name: entry.offer.name,
                base_agent: None,
                command: entry.command,
                env: entry.env,
                options: std::collections::BTreeMap::new(),
                disabled_tools: Vec::new(),
                notes: None,
                auto_compact_pct: None,
                auto_compact_window: None,
            }
        })
    }

    pub(super) fn profile_for(&self, session: &SessionId) -> Option<agent::profiles::ResolvedProfile> {
        self.profile(&self.choice_for(session))
    }

    pub(super) fn agent_env_by(&self, choice: &str) -> std::collections::BTreeMap<String, String> {
        let id = match choice {
            AGENT_CUSTOM => return std::collections::BTreeMap::new(),
            AGENT_AUTO => {
                if self.given.is_some() {
                    return std::collections::BTreeMap::new();
                }
                let Some(id) = self.steady_auto_id() else {
                    return std::collections::BTreeMap::new();
                };
                id
            }
            id => self.profile(id).and_then(|p| p.base_agent).unwrap_or_else(|| id.to_owned()),
        };
        self.agents.env_of(&id)
    }

    pub(super) fn effective_agent_env_by(&self, choice: &str) -> std::collections::BTreeMap<String, String> {
        let mut env = self.agent_env_by(choice);
        if let Some(profile) = self.profile(choice) {
            env.extend(profile.env);
        }
        env
    }

    pub(super) fn agent_env_for(&self, session: &SessionId) -> std::collections::BTreeMap<String, String> {
        self.agent_env_by(&self.choice_for(session))
    }

    fn read_synced_agent_prefs(s: &Settings<'_>) -> Result<SyncedAgentPrefs> {
        let ts = |key: &str| -> Result<Option<u64>> { Ok(s.get(key)?.and_then(|v| v.parse::<u64>().ok())) };
        let raw_agent = s.get(AGENT)?;
        let synced_agent = s.get(AGENT_SYNCED)?;
        let default_agent = match (raw_agent.as_deref(), synced_agent.as_deref(), ts(AGENT_AT)?) {
            (_, Some(saved), Some(updated_ms)) if !saved.is_empty() && saved != AGENT_CUSTOM => {
                SyncedText { updated_ms, text: saved.to_owned() }
            }
            (Some(AGENT_CUSTOM), _, _) => SyncedText::default(),
            (Some(cur), _, Some(updated_ms)) => SyncedText { updated_ms, text: cur.to_owned() },
            (Some(cur), _, None) if cur != AGENT_AUTO => SyncedText { updated_ms: 1, text: cur.to_owned() },
            (None, _, Some(updated_ms)) => SyncedText { updated_ms, text: AGENT_AUTO.to_owned() },
            _ => SyncedText::default(),
        };
        let failover_on = s.get(AUTO_FAILOVER)?.as_deref() == Some("true");
        let auto_failover = match ts(AUTO_FAILOVER_AT)? {
            Some(updated_ms) => SyncedBool { updated_ms, value: failover_on },
            None if failover_on => SyncedBool { updated_ms: 1, value: true },
            None => SyncedBool::default(),
        };
        let order_items: Vec<String> = s
            .get(FAILOVER_ORDER)?
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_owned)
            .collect();
        let failover_order = match ts(FAILOVER_ORDER_AT)? {
            Some(updated_ms) => SyncedStringList { updated_ms, items: order_items },
            None if !order_items.is_empty() => SyncedStringList { updated_ms: 1, items: order_items },
            None => SyncedStringList::default(),
        };
        let compact_val = s.get(COMPACT_AT)?.and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
        let compact_at = match ts(COMPACT_AT_TS)? {
            Some(updated_ms) => SyncedU64 { updated_ms, value: compact_val },
            None if compact_val > 0 => SyncedU64 { updated_ms: 1, value: compact_val },
            None => SyncedU64::default(),
        };
        let guardian_off = s.get(GUARDIAN)?.as_deref() == Some("false");
        let guardian = match ts(GUARDIAN_AT)? {
            Some(updated_ms) => SyncedBool { updated_ms, value: !guardian_off },
            None if guardian_off => SyncedBool { updated_ms: 1, value: false },
            None => SyncedBool::default(),
        };
        let mut options = BTreeMap::new();
        for (key, value) in s.under(OPTION)? {
            let Some(rest) = key.strip_prefix(OPTION) else { continue };
            if rest.is_empty() || rest.len() > MAX_SYNCED_OPTION_BYTES || value.len() > MAX_SYNCED_OPTION_BYTES {
                continue;
            }
            let updated_ms = ts(&format!("{OPTION_AT}{rest}"))?.unwrap_or(1);
            options.insert(rest.to_owned(), SyncedText { updated_ms, text: value });
        }
        for (key, raw_ts) in s.under(OPTION_AT)? {
            let Some(rest) = key.strip_prefix(OPTION_AT) else { continue };
            if options.contains_key(rest) || rest.is_empty() || rest.len() > MAX_SYNCED_OPTION_BYTES {
                continue;
            }
            if let Ok(updated_ms) = raw_ts.parse::<u64>()
                && updated_ms > 0
            {
                options.insert(rest.to_owned(), SyncedText { updated_ms, text: String::new() });
            }
        }
        Ok(SyncedAgentPrefs { default_agent, auto_failover, failover_order, compact_at, guardian, options })
    }

    fn write_stamped(&self, key: &str, ts_key: &str, value: Option<&str>) -> Result<()> {
        let prev = self.setting(ts_key).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
        let next = bump_ms(prev);
        Settings::write(&self.shared, |s| {
            match value {
                Some(v) => s.set(key, v)?,
                None => s.unset(key)?,
            }
            s.set(ts_key, &next.to_string())
        })
    }

    /// Builds the full cross-device LWW snapshot for this host (instructions + own_words).
    pub(super) fn shared_config(&self) -> SharedConfig {
        let (instructions, own_words, pinned_dock, agents) = Settings::read(&self.shared, |s| {
            let mut instructions = BTreeMap::new();
            for id in told::changeable_ids() {
                let raw_words = s.get(&format!("{INSTRUCTION}{id}"))?;
                let raw_off = s.get(&format!("{INSTRUCTION_OFF}{id}"))?;
                let raw_deleted = s.get(&format!("{INSTRUCTION_DELETED}{id}"))?;
                let raw_at = s.get(&format!("{INSTRUCTION_AT}{id}"))?;
                if raw_words.is_none() && raw_off.is_none() && raw_deleted.is_none() && raw_at.is_none() {
                    continue;
                }
                let (yours, from) = match raw_words.as_deref().and_then(told::decode_changed) {
                    Some((w, f)) => (Some(w), f),
                    None => (None, String::new()),
                };
                let off = raw_off.is_some();
                let deleted = raw_deleted.is_some();
                let updated_ms = raw_at.as_deref().and_then(|s| s.parse::<u64>().ok()).unwrap_or(1);
                instructions.insert(id.to_owned(), SyncedPiece { updated_ms, yours, from, off, deleted });
            }

            let own = s.get(OWN_WORDS)?.unwrap_or_default();
            let own_at = s.get(OWN_WORDS_AT)?.and_then(|s| s.parse::<u64>().ok());
            let own_words = match own_at {
                Some(ts) => SyncedText { updated_ms: ts, text: own },
                None if !own.is_empty() => SyncedText { updated_ms: 1, text: own },
                None => SyncedText::default(),
            };
            let mut pinned_items = Vec::new();
            if let Some(raw_pinned) = s.get(PINNED_DOCK)? {
                for part in raw_pinned.split(',').map(str::trim).filter(|part| !part.is_empty()) {
                    if pinned_items.len() >= MAX_PINNED_DOCK_ITEMS {
                        break;
                    }
                    if !pinned_items.iter().any(|existing: &String| existing == part) {
                        pinned_items.push(part.to_owned());
                    }
                }
            }
            let pinned_at = s.get(PINNED_DOCK_AT)?.and_then(|v| v.parse::<u64>().ok());
            let pinned_dock = match pinned_at {
                Some(ts) => SyncedStringList { updated_ms: ts, items: pinned_items },
                None if !pinned_items.is_empty() => SyncedStringList { updated_ms: 1, items: pinned_items },
                None => SyncedStringList::default(),
            };
            let agents = Self::read_synced_agent_prefs(s)?;
            Ok((instructions, own_words, pinned_dock, agents))
        })
        .unwrap_or_default();

        SharedConfig {
            instructions,
            own_words,
            forges: self.forges.synced_snapshot(),
            oauth_apps: self.connectors.synced_apps(),
            connectors: self.connectors.synced_accounts(),
            plugins: self.plugins.get().map(|m| m.synced_snapshot()).unwrap_or_default(),
            pinned_dock,
            agents,
        }
    }

    /// Merges incoming portable cross-device config (instructions + own_words) into this host via LWW.
    pub(super) fn sync_config(&self, incoming: &SharedConfig) -> Result<()> {
        let max_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64)
            .saturating_add(60_000);
        let mut sanitized = incoming.clone();
        clamp_timestamps(&mut sanitized, max_ms);
        let before = self.shared_config();
        let mut merged = before.clone();
        if !merged.merge(&sanitized) {
            return Ok(());
        }

        let mut any_applied = false;

        if merged.instructions != before.instructions || merged.own_words != before.own_words {
            any_applied |= Settings::write(&self.shared, |s| {
                let mut wrote = false;
                for (id, piece) in &merged.instructions {
                    if before.instructions.get(id) == Some(piece) {
                        continue;
                    }
                    if told::switchable(id).is_err() {
                        continue;
                    }
                    let words_key = format!("{INSTRUCTION}{id}");
                    let off_key = format!("{INSTRUCTION_OFF}{id}");
                    let del_key = format!("{INSTRUCTION_DELETED}{id}");
                    let at_key = format!("{INSTRUCTION_AT}{id}");
                    match piece.yours.as_deref() {
                        Some(words) => match told::encode_changed(id, words, &piece.from)? {
                            Some(encoded) => s.set(&words_key, &encoded)?,
                            None => s.unset(&words_key)?,
                        },
                        None => s.unset(&words_key)?,
                    }
                    if piece.off {
                        s.set(&off_key, "true")?;
                    } else {
                        s.unset(&off_key)?;
                    }
                    if piece.deleted {
                        s.set(&del_key, "true")?;
                    } else {
                        s.unset(&del_key)?;
                    }
                    s.set(&at_key, &piece.updated_ms.to_string())?;
                    wrote = true;
                }

                if merged.own_words != before.own_words {
                    let checked = told::own(&merged.own_words.text)?;
                    if checked.is_empty() {
                        s.unset(OWN_WORDS)?;
                    } else {
                        s.set(OWN_WORDS, checked)?;
                    }
                    s.set(OWN_WORDS_AT, &merged.own_words.updated_ms.to_string())?;
                    wrote = true;
                }
                Ok(wrote)
            })?;
        }

        if merged.forges != before.forges {
            any_applied |= self.forges.apply_synced(&merged.forges)?;
        }
        if merged.oauth_apps != before.oauth_apps {
            any_applied |= self.connectors.apply_synced_apps(&merged.oauth_apps)?;
        }
        if merged.connectors != before.connectors {
            any_applied |= self.connectors.apply_synced_accounts(&merged.connectors)?;
        }
        if merged.pinned_dock != before.pinned_dock {
            let mut valid = Vec::new();
            for part in &merged.pinned_dock.items {
                let trimmed = part.trim();
                let Some((plugin_id, dock_id)) = trimmed.split_once(':') else { continue };
                if !valid_plugin_id(plugin_id) || !valid_plugin_tool_name(dock_id) {
                    continue;
                }
                if !valid.iter().any(|existing: &String| existing == trimmed) {
                    valid.push(trimmed.to_owned());
                    if valid.len() >= MAX_PINNED_DOCK_ITEMS {
                        break;
                    }
                }
            }
            Settings::write(&self.shared, |s| {
                if valid.is_empty() {
                    s.unset(PINNED_DOCK)?;
                } else {
                    s.set(PINNED_DOCK, &valid.join(","))?;
                }
                s.set(PINNED_DOCK_AT, &merged.pinned_dock.updated_ms.to_string())?;
                Ok(())
            })?;
            any_applied = true;
        }
        if merged.agents != before.agents {
            any_applied |= self.apply_synced_agent_prefs(&before.agents, &merged.agents)?;
        }
        if merged.plugins != before.plugins
            && let Some(plugins) = self.plugins.get()
        {
            any_applied |= plugins.apply_synced(&merged.plugins)?;
        }

        if any_applied {
            self.shared.tell(Change::Settings);
        }
        Ok(())
    }

    fn providers_line_of(&self, all_agents: &[AgentOffer]) -> String {
        let enabled: Vec<&AgentOffer> = all_agents.iter().filter(|a| a.found && !a.disabled).collect();
        if enabled.is_empty() {
            return String::new();
        }
        let handles = provider_handles(enabled.iter().map(|a| (a.id.as_str(), a.name.as_str())));
        let listed: Vec<String> =
            handles.into_iter().map(|h| format!("{} (@{}, id: {})", h.name, h.handle, h.agent_id)).collect();
        format!(
            "{}. Call `list_agents` for models/effort/quotas, `consult` for a Right Stage sidecar, or \
             `start_session` for an independent session.",
            listed.join(", ")
        )
    }

    /// Installed, enabled agent offers (built-in + custom profiles) with cached options, without
    /// querying Tailscale, machine info, or plugin catalogs.
    pub(super) fn enabled_agents(&self) -> Vec<AgentOffer> {
        let disabled = self.disabled_agents();
        let mut out: Vec<AgentOffer> = self
            .agents
            .offers()
            .into_iter()
            .filter(|offer| offer.found && !disabled.contains(&offer.id))
            .map(|offer| AgentOffer { options: self.options_of(&offer.name), ..offer })
            .collect();
        out.extend(self.profile_offers().into_iter().filter(|offer| offer.found && !disabled.contains(&offer.id)));
        out
    }

    fn providers_line(&self) -> String {
        self.providers_line_of(&self.enabled_agents())
    }

    fn profile_offers(&self) -> Vec<AgentOffer> {
        let disabled = self.disabled_agents();
        let mut out: Vec<AgentOffer> = match agent::profiles::load(self.shared.home()) {
            Ok(file) => file
                .profiles
                .keys()
                .filter_map(|id| {
                    let resolved = file.resolve(id, |base| self.agents.start(base));
                    let (name, found, trouble, account) = match resolved {
                        Ok(Some(profile)) => {
                            let note = profile.notes.unwrap_or_else(|| {
                                profile
                                    .base_agent
                                    .as_deref()
                                    .map(|base| format!("Profile extending {base}"))
                                    .unwrap_or_else(|| "Custom profile".to_owned())
                            });
                            (profile.name, true, String::new(), note)
                        }
                        Ok(None) => return None,
                        Err(why) => {
                            let label = file.profiles[id].label.clone().unwrap_or_else(|| id.clone());
                            (label, false, format!("{why:#}"), String::new())
                        }
                    };
                    Some(AgentOffer {
                        id: id.clone(),
                        name,
                        found,
                        trouble,
                        account,
                        signed_in: found.then_some(true),
                        disabled: disabled.contains(id),
                        quota: None,
                        ..AgentOffer::default()
                    })
                })
                .collect(),
            Err(_) => Vec::new(),
        };
        if let Some(plugins) = self.plugins.get() {
            for entry in plugins.provider_entries(&disabled) {
                if !out.iter().any(|existing| existing.id == entry.offer.id) {
                    out.push(entry.offer);
                }
            }
        }
        out
    }

    fn offers_for_routing(&self) -> Vec<AgentOffer> {
        let disabled = self.disabled_agents();
        let probes = self.probes().clone();
        let mut offers: Vec<AgentOffer> = self
            .agents
            .offers()
            .into_iter()
            .map(|offer| {
                let probed = match probes.get(&offer.name) {
                    Some(Probe::Heard) => Some(true),
                    Some(Probe::SignedOut) => Some(false),
                    _ => None,
                };
                AgentOffer {
                    options: self.options_of(&offer.name),
                    signed_in: offer.signed_in.or(probed),
                    disabled: disabled.contains(&offer.id),
                    ..offer
                }
            })
            .collect();
        offers.extend(self.profile_offers());
        offers
    }

    fn steady_auto_id(&self) -> Option<String> {
        let offers = self.offers_for_routing();
        routing::pick_steady_default(&offers, &self.failover_order()).map(|offer| offer.id.clone())
    }

    pub(super) fn active_agent_load(&self) -> HashMap<String, usize> {
        match self.store().snapshot() {
            Ok(Event::Snapshot { sessions, .. }) => routing::active_load_from_sessions(&sessions),
            _ => HashMap::new(),
        }
    }

    pub(super) fn taking_by(&self, choice: &str) -> Option<(String, Vec<String>)> {
        match choice {
            AGENT_CUSTOM => {
                let written = self.setting(COMMAND)?;
                agent::command_line(&written).map(|command| (self.called(&command), command))
            }
            AGENT_AUTO => self.given.clone().map(|command| (self.called(&command), command)).or_else(|| {
                let id = self.steady_auto_id()?;
                self.agents.start(&id).or_else(|| self.profile(&id).map(|p| (p.name, p.command)))
            }),
            id => (!self.is_disabled(id))
                .then(|| self.agents.start(id).or_else(|| self.profile(id).map(|p| (p.name, p.command))))
                .flatten(),
        }
    }

    pub(super) fn route_session(&self, asked: Option<&str>) -> Result<(String, Option<String>)> {
        let asked = asked.map(str::trim).filter(|s| !s.is_empty());
        let force_auto = asked.is_some_and(|s| s.eq_ignore_ascii_case(AGENT_AUTO));
        if let Some(concrete) = asked.filter(|_| !force_auto) {
            return Ok((self.pin(Some(concrete))?, None));
        }
        let choice = self.choice();
        if (force_auto || choice == AGENT_AUTO) && self.given.is_some() {
            return Ok((AGENT_AUTO.to_owned(), None));
        }
        if !force_auto && choice == AGENT_CUSTOM {
            return Ok((AGENT_CUSTOM.to_owned(), None));
        }
        let settings = HostSettings {
            agent: choice.clone(),
            auto_failover: self.auto_failover(),
            failover_order: self.failover_order(),
            agents: self.offers_for_routing(),
            ..HostSettings::default()
        };
        let load = self.active_agent_load();
        match routing::choose_for_host(&settings, &load, force_auto) {
            Some(route) => Ok((route.id.clone(), routing::diversion_moment(&route))),
            None => Ok((self.pin(None)?, None)),
        }
    }

    pub(super) fn pin(&self, asked: Option<&str>) -> Result<String> {
        let asked = asked.map(str::trim).filter(|asked| !asked.is_empty());
        let force_auto = asked.is_some_and(|s| s.eq_ignore_ascii_case(AGENT_AUTO));
        if asked.is_none() || force_auto {
            let choice = self.choice();
            if (force_auto || choice == AGENT_AUTO) && self.given.is_some() {
                return Ok(AGENT_AUTO.to_owned());
            }
            if force_auto || choice == AGENT_AUTO {
                return Ok(self.steady_auto_id().unwrap_or_else(|| AGENT_AUTO.to_owned()));
            }
            return Ok(choice);
        }
        let asked = asked.unwrap();
        let mut offers = self.agents.offers();
        offers.extend(self.profile_offers());
        let disabled = self.disabled_agents();
        let installed: Vec<&str> = offers
            .iter()
            .filter(|offer| offer.found && !disabled.contains(&offer.id))
            .map(|offer| offer.name.as_str())
            .collect();
        let installed = match installed.as_slice() {
            [] => "No agent is enabled on it.".to_owned(),
            names => format!("Enabled on it: {}.", names.join(", ")),
        };
        let named = |offer: &&AgentOffer| offer.id == asked || offer.name.eq_ignore_ascii_case(asked);
        let Some(offer) = offers.iter().find(named) else {
            bail!("This computer has no agent called {asked}. {installed}")
        };
        if !offer.found {
            bail!("{} is not installed on this computer. {installed}", offer.name)
        }
        if disabled.contains(&offer.id) {
            bail!("{} is turned off on this computer. {installed}", offer.name)
        }
        Ok(offer.id.clone())
    }

    pub(super) fn options_of(&self, agent: &str) -> Vec<AgentOption> {
        Settings::read(&self.shared, |s| {
            let said = s.get(&format!("{OFFERS}{agent}"))?;
            let mut options: Vec<AgentOption> =
                said.and_then(|said| serde_json::from_str(&said).ok()).unwrap_or_default();
            for option in &mut options {
                let chosen = s.get(&format!("{OPTION}{agent}:{}", option.id))?;
                option.chosen = chosen
                    .filter(|value| option.choices.iter().any(|choice| choice.value == *value))
                    .unwrap_or_default();
            }
            Ok(options)
        })
        .unwrap_or_default()
    }

    pub(super) fn keep_options(&self, agent: &str, said: &[AgentOption]) -> Result<()> {
        let key = format!("{OFFERS}{agent}");
        let existing: Vec<AgentOption> =
            self.setting(&key).and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default();
        let merged = merge_live_options(existing, said);
        self.set_setting(&key, &serde_json::to_string(&merged)?)
    }

    fn commands_of(&self, agent: &str) -> Vec<AgentCommand> {
        let said = self.setting(&format!("{COMMANDS}{agent}"));
        said.and_then(|said| serde_json::from_str(&said).ok()).unwrap_or_default()
    }

    pub(super) fn keep_commands(&self, agent: &str, said: &[AgentCommand]) -> Result<()> {
        self.set_setting(&format!("{COMMANDS}{agent}"), &serde_json::to_string(said)?)
    }

    fn apply_synced_agent_prefs(&self, before: &SyncedAgentPrefs, merged: &SyncedAgentPrefs) -> Result<bool> {
        let incoming_default = merged.default_agent.text.trim();
        let default_install_present = !incoming_default.is_empty()
            && incoming_default != AGENT_AUTO
            && incoming_default != AGENT_CUSTOM
            && (self.agents.start(incoming_default).is_some() || self.profile(incoming_default).is_some());
        Settings::write(&self.shared, |s| {
            let mut wrote = false;
            if merged.default_agent != before.default_agent && merged.default_agent.updated_ms > 0 {
                let text = merged.default_agent.text.trim();
                if text != AGENT_CUSTOM {
                    if text.is_empty() || text == AGENT_AUTO {
                        s.set(AGENT, AGENT_AUTO)?;
                        s.unset(AGENT_SYNCED)?;
                    } else if default_install_present && s.get(&format!("{AGENT_DISABLED}{text}"))?.is_none() {
                        s.set(AGENT, text)?;
                        s.unset(AGENT_SYNCED)?;
                    } else {
                        s.set(AGENT_SYNCED, text)?;
                    }
                    s.set(AGENT_AT, &merged.default_agent.updated_ms.to_string())?;
                    wrote = true;
                }
            }
            if merged.auto_failover != before.auto_failover && merged.auto_failover.updated_ms > 0 {
                if merged.auto_failover.value {
                    s.set(AUTO_FAILOVER, "true")?;
                } else {
                    s.unset(AUTO_FAILOVER)?;
                }
                s.set(AUTO_FAILOVER_AT, &merged.auto_failover.updated_ms.to_string())?;
                wrote = true;
            }
            if merged.failover_order != before.failover_order && merged.failover_order.updated_ms > 0 {
                let mut ids = Vec::new();
                for part in merged.failover_order.items.iter().map(|p| p.trim()).filter(|p| !p.is_empty()) {
                    if !ids.iter().any(|existing: &String| existing == part) {
                        ids.push(part.to_owned());
                    }
                }
                if ids.is_empty() {
                    s.unset(FAILOVER_ORDER)?;
                } else {
                    s.set(FAILOVER_ORDER, &ids.join(","))?;
                }
                s.set(FAILOVER_ORDER_AT, &merged.failover_order.updated_ms.to_string())?;
                wrote = true;
            }
            if merged.compact_at != before.compact_at && merged.compact_at.updated_ms > 0 {
                let v = merged.compact_at.value;
                if v == 0 || (100_000..=1_000_000).contains(&v) {
                    if v == 0 {
                        s.unset(COMPACT_AT)?;
                    } else {
                        s.set(COMPACT_AT, &v.to_string())?;
                    }
                    s.set(COMPACT_AT_TS, &merged.compact_at.updated_ms.to_string())?;
                    wrote = true;
                }
            }
            if merged.guardian != before.guardian && merged.guardian.updated_ms > 0 {
                if merged.guardian.value {
                    s.unset(GUARDIAN)?;
                } else {
                    s.set(GUARDIAN, "false")?;
                }
                s.set(GUARDIAN_AT, &merged.guardian.updated_ms.to_string())?;
                wrote = true;
            }
            for (opt_key, entry) in &merged.options {
                if before.options.get(opt_key) == Some(entry) || entry.updated_ms == 0 {
                    continue;
                }
                if opt_key.is_empty()
                    || opt_key.len() > MAX_SYNCED_OPTION_BYTES
                    || entry.text.len() > MAX_SYNCED_OPTION_BYTES
                {
                    continue;
                }
                let val_key = format!("{OPTION}{opt_key}");
                let at_key = format!("{OPTION_AT}{opt_key}");
                if entry.text.is_empty() {
                    s.unset(&val_key)?;
                } else {
                    s.set(&val_key, &entry.text)?;
                }
                s.set(&at_key, &entry.updated_ms.to_string())?;
                wrote = true;
            }
            Ok(wrote)
        })
    }

    /// Chooses an option of the agent new sessions start with, given as `id`, or of another agent
    /// installed here, as `agent:id`.
    fn choose_option(&self, key: &str, value: &str) -> Result<()> {
        let named = key.split_once(':').filter(|(agent, _)| self.agents.knows(agent));
        let (agent, id) = match named {
            Some((agent, id)) => {
                let Some((name, _)) = self.agents.start(agent) else { bail!("That agent is not installed here.") };
                (name, id)
            }
            None => {
                let Some((name, _)) = self.taking() else { bail!("No agent would start on this host now.") };
                (name, key)
            }
        };
        let options = self.options_of(&agent);
        let Some(option) = options.iter().find(|option| option.id == id) else {
            bail!("The agent on this host has not offered that to choose.")
        };
        let key = format!("{OPTION}{agent}:{id}");
        let ts_key = format!("{OPTION_AT}{agent}:{id}");
        if value.is_empty() {
            self.write_stamped(&key, &ts_key, None)?;
        } else {
            if !option.choices.iter().any(|choice| choice.value == value) {
                bail!("{} cannot be set to that.", option.name)
            }
            self.write_stamped(&key, &ts_key, Some(value))?;
        }
        self.tell(Change::Settings);
        Ok(())
    }

    pub(super) fn offered(&self, agent: &str, option: &str, value: &str) -> Result<()> {
        let options = self.options_of(agent);
        let Some(known) = options.iter().find(|known| known.id == option) else {
            bail!("The agent on this host has not offered that to choose.")
        };
        if !value.is_empty() && !known.choices.iter().any(|choice| choice.value == value) {
            bail!("{} cannot be set to that.", known.name)
        }
        Ok(())
    }

    /// Cached static hardware, OS, and capability summary for this host, plus its user note.
    pub(super) fn machine(&self) -> MachineInfo {
        let mut info = self.machine.lock().unwrap_or_else(|e| e.into_inner()).clone();
        info.note = self.setting(MACHINE_NOTE).unwrap_or_default();
        info
    }

    /// On-demand, cached live resource snapshot (CPU/load, available RAM, disk, GPU, battery).
    pub(super) fn resources(&self) -> Option<icebow_proto::MachineResources> {
        let has_cuda = {
            let info = self.machine.lock().unwrap_or_else(|e| e.into_inner());
            info.capabilities.iter().any(|cap| cap.eq_ignore_ascii_case("cuda"))
        };
        self.resources.sample(has_cuda, self.shared.home())
    }

    fn system_label() -> &'static str {
        match std::env::consts::OS {
            "macos" => "macOS",
            "windows" => "Windows",
            "linux" => "Linux",
            other => other,
        }
    }

    /// Compact single-line description of this computer for the local agent system prompt.
    fn machine_line_of(&self, info: &MachineInfo) -> String {
        let spec = info.summary(Self::system_label());
        let mut details = vec![spec];
        if !info.capabilities.is_empty() {
            details.push(format!("capabilities: {}", info.capabilities.join(", ")));
        }
        if !info.note.trim().is_empty() {
            details.push(format!("note: {}", info.note.trim()));
        }
        let body = details.join("; ");
        let name = Settings::host_name(&self.shared).unwrap_or_default();
        if name.trim().is_empty() { body } else { format!("{} ({body})", name.trim()) }
    }

    fn machine_line(&self) -> String {
        self.machine_line_of(&self.machine())
    }

    fn rex_line_of(hosts: &[icebow_proto::RexHostStatus]) -> String {
        let enabled: Vec<String> = hosts
            .iter()
            .filter(|h| h.enabled)
            .map(|h| match h.state {
                icebow_proto::RexHostState::Connected => {
                    let sessions = match h.session_count {
                        0 => "no sessions".to_owned(),
                        1 => "1 session".to_owned(),
                        n => format!("{n} sessions"),
                    };
                    if h.blocked_count > 0 {
                        format!("{} ({sessions}, {} blocked)", h.label, h.blocked_count)
                    } else {
                        format!("{} ({sessions})", h.label)
                    }
                }
                icebow_proto::RexHostState::Connecting => format!("{} (connecting)", h.label),
                icebow_proto::RexHostState::Disconnected => format!("{} (disconnected)", h.label),
                icebow_proto::RexHostState::Error => format!("{} (error)", h.label),
            })
            .collect();
        if enabled.is_empty() {
            return String::new();
        }
        format!(
            "{}. Call `list_rex`, `start_rex`, `message_rex`, or `read_rex` to inspect or collaborate with Rex panes \
             (`message_rex`/`start_rex` wake this session automatically on completion; pass `include_reply_hint: true` \
             when messaging a coding agent inside Rex).",
            enabled.join(", ")
        )
    }

    fn rex_line(&self) -> String {
        self.rex.get().map(|r| Self::rex_line_of(&r.statuses())).unwrap_or_default()
    }

    pub(super) fn has_rex_hosts(&self) -> bool {
        self.rex.get().is_some_and(|r| r.statuses().iter().any(|h| h.enabled))
    }

    /// What Icebow tells the agent of a session that `has` what it has, in the person's words.
    pub(super) fn told(&self, has: &Has) -> String {
        self.theirs().told(has, &self.machine_line(), &self.providers_line(), &self.rex_line())
    }

    /// The person's words for what Icebow tells the agents it starts here.
    fn theirs(&self) -> told::Theirs {
        let (changed, off, deleted, own) = Settings::read(&self.shared, |s| {
            let under = |prefix: &str| -> Result<Vec<(String, String)>> {
                Ok(s.under(prefix)?
                    .into_iter()
                    .filter_map(|(key, kept)| Some((key.strip_prefix(prefix)?.to_owned(), kept)))
                    .collect())
            };
            let off = under(INSTRUCTION_OFF)?.into_iter().map(|(id, _)| id).collect::<Vec<_>>();
            let deleted = under(INSTRUCTION_DELETED)?.into_iter().map(|(id, _)| id).collect::<Vec<_>>();
            let own = s.get(OWN_WORDS)?.unwrap_or_default();
            Ok((under(INSTRUCTION)?, off, deleted, own))
        })
        .unwrap_or_default();
        told::Theirs::from_kept(changed, off, deleted, own, told::own_file(self.shared.home()))
    }

    /// Keeps the person's words in place of a piece of what Icebow tells agents (`instruction:<id>`),
    /// whether they turned one off (`instruction-off:<id>`, `true` or empty), whether they removed
    /// a template (`instruction-deleted:<id>`, `true` or empty, or `*` to restore all), or their
    /// own words: from any of their devices, as what they say to a session is.
    fn set_words(&self, key: &str, words: &str) -> Result<()> {
        let stamp = |s: &mut Settings<'_>, at_key: &str| -> Result<()> {
            let prev = s.get(at_key)?.and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            s.set(at_key, &bump_ms(prev).to_string())
        };
        if let Some(id) = key.strip_prefix(INSTRUCTION_DELETED) {
            if id == "*" {
                return match words {
                    "false" | "0" | "off" | "" => Settings::write(&self.shared, |s| {
                        for piece_id in told::changeable_ids() {
                            let del_key = format!("{INSTRUCTION_DELETED}{piece_id}");
                            if s.get(&del_key)?.is_some() {
                                s.unset(&del_key)?;
                                s.unset(&format!("{INSTRUCTION_OFF}{piece_id}"))?;
                                s.unset(&format!("{INSTRUCTION}{piece_id}"))?;
                                stamp(s, &format!("{INSTRUCTION_AT}{piece_id}"))?;
                            }
                        }
                        Ok(())
                    }),
                    other => bail!("All removed templates are restored with empty or false, not {other}."),
                };
            }
            told::switchable(id)?;
            let at_key = format!("{INSTRUCTION_AT}{id}");
            return match words {
                "true" | "1" | "on" => Settings::write(&self.shared, |s| {
                    s.set(key, "true")?;
                    stamp(s, &at_key)
                }),
                "false" | "0" | "off" | "" => Settings::write(&self.shared, |s| {
                    s.unset(key)?;
                    s.unset(&format!("{INSTRUCTION_OFF}{id}"))?;
                    s.unset(&format!("{INSTRUCTION}{id}"))?;
                    stamp(s, &at_key)
                }),
                other => bail!("A template is removed with true and restored with false, not {other}."),
            };
        }
        if let Some(id) = key.strip_prefix(INSTRUCTION_OFF) {
            told::switchable(id)?;
            let at_key = format!("{INSTRUCTION_AT}{id}");
            return match words {
                "true" | "1" | "on" => Settings::write(&self.shared, |s| {
                    s.set(key, "true")?;
                    stamp(s, &at_key)
                }),
                "false" | "0" | "off" | "" => Settings::write(&self.shared, |s| {
                    s.unset(key)?;
                    stamp(s, &at_key)
                }),
                other => bail!("A piece is turned off with true and back on with false, not {other}."),
            };
        }
        if let Some(id) = key.strip_prefix(INSTRUCTION) {
            let off = format!("{INSTRUCTION_OFF}{id}");
            let deleted = format!("{INSTRUCTION_DELETED}{id}");
            let at_key = format!("{INSTRUCTION_AT}{id}");
            let kept = told::kept(id, words)?;
            return Settings::write(&self.shared, |s| {
                match kept {
                    told::Kept::Theirs(kept) => {
                        s.set(key, &kept)?;
                        s.unset(&off)?;
                        s.unset(&deleted)?;
                    }
                    told::Kept::Icebows => {
                        s.unset(key)?;
                        s.unset(&off)?;
                        s.unset(&deleted)?;
                    }
                    told::Kept::Off => {
                        s.unset(key)?;
                        s.set(&off, "true")?;
                    }
                }
                stamp(s, &at_key)
            });
        }
        let own = told::own(words)?;
        Settings::write(&self.shared, |s| {
            match own {
                "" => s.unset(OWN_WORDS)?,
                own => s.set(OWN_WORDS, own)?,
            }
            stamp(s, OWN_WORDS_AT)
        })
    }

    pub(super) fn settings(&self) -> HostSettings {
        let kept = |key: &str| self.setting(key);
        let theirs = self.theirs();
        let probe = self.taking().and_then(|(name, _)| self.probes().get(&name).cloned());
        let system = Self::system_label();
        let machine = self.machine();
        let machine_line = self.machine_line_of(&machine);
        let disabled = self.disabled_agents();
        let agents = self.agents.offers().into_iter().map(|offer| {
            let probed = match self.probes().get(&offer.name) {
                Some(Probe::Heard) => Some(true),
                Some(Probe::SignedOut) => Some(false),
                _ => None,
            };
            let signed_in = offer.signed_in.or(probed);
            let is_disabled = disabled.contains(&offer.id);
            let can_sign_out = offer.found && signed_in != Some(false) && self.agents.can_sign_out(&offer.id);
            AgentOffer {
                options: self.options_of(&offer.name),
                commands: self.commands_of(&offer.name),
                signed_in,
                sign_ins: self.logins(&offer.id).into_iter().map(|login| login.way).collect(),
                disabled: is_disabled,
                can_sign_out,
                ..offer
            }
        });
        let taking = self.taking().map(|(name, _)| name);
        let mut all_agents: Vec<AgentOffer> = agents.collect();
        all_agents.extend(self.profile_offers());
        let providers_line = self.providers_line_of(&all_agents);
        let rex_line = self.rex_line();
        HostSettings {
            name: Settings::host_name(&self.shared).unwrap_or_default(),
            checked_ms: self.agents.checked_ms(),
            agents: all_agents,
            updating: self.agents.updating(),
            agent: kept(AGENT).unwrap_or_else(|| AGENT_AUTO.to_owned()),
            command: kept(COMMAND).unwrap_or_default(),
            options: taking.as_deref().map(|agent| self.options_of(agent)).unwrap_or_default(),
            commands: taking.as_deref().map(|agent| self.commands_of(agent)).unwrap_or_default(),
            taking,
            asking: probe.as_ref().is_some_and(|probe| matches!(probe, Probe::Asking)),
            unheard: match probe {
                Some(Probe::Failed(why)) => why,
                _ => String::new(),
            },
            relays: self.relays().unwrap_or_else(|| icebow_link::Relays::Public.name().to_owned()),
            tailnet: self.pairing.tailnet(),
            tailscale: self.pairing.tailscale(),
            host_id: icebow_link::own_host(self.shared.home()).map(|id| id.0).unwrap_or_default(),
            build: env!("CARGO_PKG_VERSION").to_owned(),
            system: system.to_owned(),
            machine,
            proxy: self.proxy(),
            rex_hosts: Vec::new(),
            home: self.shared.home().to_string_lossy().into_owned(),
            unasked: self.pairing.unasked(&HostId(THIS_COMPUTER.to_owned())),
            instructions: theirs.listed(self.shared.home(), &machine_line, &providers_line, &rex_line),
            own_words: theirs.own().to_owned(),
            guardian: self.guardian(),
            keep_awake: self.keep_awake(),
            awake_now: self.wake.active(),
            allow_tunnels: self.allow_tunnels(),
            auto_failover: self.auto_failover(),
            compact_at: self.compact_at().unwrap_or(0),
            failover_order: self.failover_order(),
            bring_in_new: self.bring_in_new(),
            bringing: *self.bringing.lock().unwrap_or_else(|poisoned| poisoned.into_inner()),
            github_disabled: !self.github(),
            forge_connections: self.forges.list(),
            connectors: self.connectors.list_accounts(),
            oauth_apps: self.connectors.list_apps(),
            builtin_oauth_providers: {
                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                    let conns = self.connectors.clone();
                    let shared = self.shared.clone();
                    rt.spawn(async move {
                        if conns.refresh_broker_providers().await {
                            shared.tell(crate::host::Change::Settings);
                        }
                    });
                }
                self.connectors.builtin_ready_providers()
            },
            shared_config: Some(self.shared_config()),
            errand_defaults_only: self.errand_defaults_only(),
            prefer_managed_agents: !self.prefer_global_agents(),
            supports_plugins: true,
            plugins: self.plugins.get().map(|m| m.list()).unwrap_or_default(),
            plugin_sync_states: self.plugins.get().map(|m| m.sync_states()).unwrap_or_default(),
            built_in_plugins: self.plugins.get().map(|m| m.built_in_catalog()).unwrap_or_default(),
            pinned_dock: self.pinned_dock(),
        }
    }

    pub(super) fn errand_defaults_only(&self) -> bool {
        self.setting(ERRAND_DEFAULTS_ONLY).is_some_and(|v| v == "true" || v == "1" || v == "on")
    }

    pub(super) fn github(&self) -> bool {
        github_enabled(&self.shared)
    }

    pub(super) fn bring_in_new(&self) -> bool {
        self.setting(BRING_IN_NEW).is_some_and(|v| v == "true")
    }

    /// Marks bringing sessions in as begun, unless it is going on already.
    pub(super) fn start_bringing(&self) -> bool {
        let mut bringing = self.bringing.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if bringing.is_some() {
            return false;
        }
        *bringing = Some(icebow_proto::Bringing::default());
        drop(bringing);
        self.tell(Change::Settings);
        true
    }

    pub(super) fn is_bringing(&self) -> bool {
        self.bringing.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).is_some()
    }

    /// Says how far bringing sessions in has come, or that it is over, to every device.
    pub(super) fn bringing(&self, now: Option<icebow_proto::Bringing>) {
        *self.bringing.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = now;
        self.tell(Change::Settings);
    }

    pub(super) fn allow_tunnels(&self) -> bool {
        self.setting(ALLOW_TUNNELS).is_some_and(|v| v == "true" || v == "1" || v == "on")
    }

    pub(super) fn auto_failover(&self) -> bool {
        self.setting(AUTO_FAILOVER).is_some_and(|v| v == "true" || v == "1" || v == "on")
    }

    /// The context at which the person has sessions compact, or `None` to leave it to their agents,
    /// as it is until they choose.
    pub(super) fn compact_at(&self) -> Option<u64> {
        self.setting(COMPACT_AT).and_then(|at| at.parse().ok()).filter(|at| *at > 0)
    }

    pub(super) fn failover_order(&self) -> Vec<String> {
        let Some(raw) = self.setting(FAILOVER_ORDER) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for part in raw.split(',').map(str::trim).filter(|part| !part.is_empty()) {
            if !out.iter().any(|existing| existing == part) {
                out.push(part.to_owned());
            }
        }
        out
    }

    pub(super) fn pinned_dock(&self) -> Vec<String> {
        let Some(raw) = self.setting(PINNED_DOCK) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for part in raw.split(',').map(str::trim).filter(|part| !part.is_empty()) {
            if out.len() >= MAX_PINNED_DOCK_ITEMS {
                break;
            }
            if !out.iter().any(|existing| existing == part) {
                out.push(part.to_owned());
            }
        }
        out
    }

    /// Picks the next healthy agent for automatic failover, skipping `failed_choice`/`failed_name`
    /// and any agents already `tried` in the current failover chain.
    pub(super) fn next_failover_agent(
        &self,
        failed_choice: &str,
        failed_name: &str,
        tried: &std::collections::HashSet<String>,
    ) -> Option<(String, String)> {
        let offers = self.offers_for_routing();
        let order = self.failover_order();
        let load = self.active_agent_load();
        routing::choose_failover(&offers, &order, failed_choice, failed_name, tried, &load)
    }

    /// Whether Guardian auto-review is enabled on this host (on by default).
    pub(super) fn guardian(&self) -> bool {
        self.setting(GUARDIAN).is_none_or(|v| v != "false" && v != "0" && v != "off")
    }

    pub(super) fn keep_awake(&self) -> KeepAwake {
        self.setting(KEEP_AWAKE).and_then(|v| KeepAwake::parse(&v)).unwrap_or_default()
    }

    /// Re-evaluates whether this host should hold an OS idle-sleep assertion.
    /// Returns `true` if the live assertion state changed.
    pub(super) fn sync_wake(&self) -> bool {
        let want = match self.keep_awake() {
            KeepAwake::Off => false,
            KeepAwake::Always => true,
            KeepAwake::WhileBusy => self.busy(),
        };
        self.wake.set(want)
    }

    /// Whether a session is running, waiting on its person, about to retry, or holding a background
    /// task that runs.
    fn busy(&self) -> bool {
        let Ok(Event::Snapshot { sessions, .. }) = self.store().snapshot() else { return false };
        sessions.iter().filter(|session| !session.settled && !session.archived).any(|session| {
            matches!(session.state, SessionState::Running | SessionState::Waiting)
                || session.retrying()
                || session.tasks.iter().any(|task| task.state == TaskState::Running)
        })
    }

    pub(super) fn look_for_agents(self: &Arc<Self>) {
        let host = self.clone();
        self.agents.look(move || host.tell(Change::Settings));
        self.check(false);
        self.probe_agents();
    }

    /// Asks the agents again whether they are signed in, and those that said no what they offer.
    pub(super) fn check_agents(self: &Arc<Self>) {
        self.signed.notify_waiters();
        self.check(true);
        self.probe_agents();
    }

    /// Forces a fresh option/account/quota refresh for one known agent (e.g. after switching its
    /// install source or custom binary path).
    pub(super) fn refresh_agent(self: &Arc<Self>, id: &str) {
        self.agents.clear_runtime_state(Some(id));
        if let Some(name) = self.agents.name_of(id) {
            self.probes().remove(&name);
        }
        self.signed.notify_waiters();
        self.check(true);
        if let Some((name, command)) = self.agents.start(id) {
            self.probe(name, command, self.agents.env_of(id));
        }
    }

    /// Forces a fresh option/account/quota refresh for all known agents (e.g. after toggling host
    /// install priority).
    pub(super) fn refresh_all_agents(self: &Arc<Self>) {
        self.agents.clear_runtime_state(None);
        self.probes().clear();
        self.signed.notify_waiters();
        self.check(true);
        let installed: Vec<(String, Vec<String>, BTreeMap<String, String>)> = self
            .agents
            .offers()
            .into_iter()
            .filter(|offer| offer.found)
            .filter_map(|offer| {
                let (name, command) = self.agents.start(&offer.id)?;
                Some((name, command, self.agents.env_of(&offer.id)))
            })
            .collect();
        for (name, command, env) in installed {
            self.probe(name, command, env);
        }
    }

    fn check(self: &Arc<Self>, again: bool) {
        let host = self.clone();
        self.agents.check(again, move || host.tell(Change::Settings));
    }

    /// Resolves a session's agent choice to the known agent whose account it works with: a known
    /// agent id, `auto`, or a profile that starts a known agent just as it is. A profile with its own
    /// environment or command may sign in to another account, so nothing known of the agent's quota
    /// is true of it.
    fn known_id(&self, choice: &str) -> Option<String> {
        if self.agents.knows(choice) {
            return Some(choice.to_owned());
        }
        if let Some(profile) = self.profile(choice) {
            let base = profile.base_agent.filter(|base| self.agents.knows(base))?;
            let (_, command) = self.agents.start(&base)?;
            return (profile.env.is_empty() && profile.command == command).then_some(base);
        }
        if choice == AGENT_AUTO {
            let (name, _) = self.taking_by(choice)?;
            return self.agents.offers().into_iter().find(|offer| offer.found && offer.name == name).map(|o| o.id);
        }
        None
    }

    /// Returns the latest cached quota snapshot for `choice`, if known.
    pub(super) fn cached_agent_quota(&self, choice: &str) -> Option<icebow_proto::AgentQuota> {
        let id = self.known_id(choice)?;
        self.agents.cached_quota(&id)
    }

    /// Checks live quota for `choice` without sending an LLM prompt when supported.
    pub(super) async fn check_agent_quota(&self, choice: &str) -> Option<agent::QuotaOutcome> {
        let id = self.known_id(choice)?;
        let (outcome, changed) = self.agents.check_quota(&id).await?;
        if changed {
            self.tell(Change::Settings);
        }
        Some(outcome)
    }

    /// Records that the agent behind `choice` just hit a usage limit working with `model`, and
    /// broadcasts updated settings.
    pub(super) fn mark_agent_spent(&self, choice: &str, model: Option<&str>, until_ms: u64) {
        if let Some(id) = self.known_id(choice)
            && self.agents.mark_spent(&id, model, until_ms)
        {
            self.tell(Change::Settings);
        }
    }

    /// Triggers a debounced quota refresh for the agent behind `choice` (e.g. after a turn ends).
    pub(super) fn refresh_agent_quota(self: &Arc<Self>, choice: &str) {
        if let Some(id) = self.known_id(choice) {
            let host = self.clone();
            self.agents.refresh_quota(&id, move || host.tell(Change::Settings));
        }
    }

    pub(super) fn probe_agents(self: &Arc<Self>) {
        let choice = self.choice();
        let taking =
            self.taking_by(&choice).map(|(name, command)| (name, command, self.effective_agent_env_by(&choice)));
        let installed = self.agents.offers().into_iter().filter(|offer| offer.found);
        let others: Vec<_> = installed
            .filter_map(|offer| {
                let (name, command) = self.agents.start(&offer.id)?;
                Some((name, command, self.agents.env_of(&offer.id)))
            })
            .collect();
        let usual = taking.as_ref().map(|(name, _, _)| name.clone());
        for (name, command, env) in taking.into_iter().chain(others) {
            let probe = self.probes().get(&name).cloned();
            let again = match probe {
                None => !self.heard(&name),
                Some(Probe::Failed(_)) => usual.as_ref() == Some(&name) && !self.heard(&name),
                Some(Probe::SignedOut) => true,
                Some(Probe::Asking | Probe::Heard) => false,
            };
            if again {
                self.probe(name, command, env);
            }
        }
    }

    /// Whether the agent told Icebow before what it offers to choose and how it signs in.
    fn heard(&self, name: &str) -> bool {
        Settings::read(&self.shared, |s| {
            Ok(s.get(&format!("{OFFERS}{name}"))?.is_some() && s.get(&format!("{LOGINS}{name}"))?.is_some())
        })
        .unwrap_or(false)
    }

    /// Probes all enabled installed agents (or the specific agent matching `only`) immediately,
    /// awaiting completion so callers like `list_agents(refresh: true)` see fresh model options.
    pub(super) async fn probe_agents_now(self: &Arc<Self>, only: Option<&str>) {
        let disabled = self.disabled_agents();
        let wanted = only.map(str::trim).filter(|s| !s.is_empty());
        let targets: Vec<(String, Vec<String>, BTreeMap<String, String>)> = self
            .agents
            .offers()
            .into_iter()
            .filter(|offer| {
                offer.found
                    && !disabled.contains(&offer.id)
                    && wanted.is_none_or(|w| offer.id == w || offer.name.eq_ignore_ascii_case(w))
            })
            .filter_map(|offer| {
                let (name, command) = self.agents.start(&offer.id)?;
                Some((name, command, self.agents.env_of(&offer.id)))
            })
            .collect();
        let mut handles = Vec::with_capacity(targets.len());
        for (name, command, env) in targets {
            handles.push(self.probe_task(name, command, env));
        }
        for handle in handles {
            let _ = handle.await;
        }
    }

    fn probe(self: &Arc<Self>, name: String, command: Vec<String>, env: BTreeMap<String, String>) {
        drop(self.probe_task(name, command, env));
    }

    fn probe_task(
        self: &Arc<Self>,
        name: String,
        command: Vec<String>,
        env: BTreeMap<String, String>,
    ) -> tokio::task::JoinHandle<()> {
        self.probes().insert(name.clone(), Probe::Asking);
        let host = self.clone();
        tokio::spawn(async move {
            let folder = host.shared.home().join("probe");
            let _ = tokio::fs::create_dir_all(&folder).await;
            let said = agent::probe(&command, &folder, &env).await;
            let probe = match said {
                Ok(probed) => {
                    let _ = Settings::write(&host.shared, |s| {
                        s.set(&format!("{LOGINS}{name}"), &serde_json::to_string(&probed.logins).unwrap_or_default())?;
                        if !probed.options.is_empty() {
                            let key = format!("{OFFERS}{name}");
                            let existing: Vec<AgentOption> =
                                s.get(&key)?.and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default();
                            let merged = merge_kept_options(existing, &probed.options);
                            s.set(&key, &serde_json::to_string(&merged).unwrap_or_default())?;
                        }
                        if !probed.commands.is_empty() {
                            s.set(
                                &format!("{COMMANDS}{name}"),
                                &serde_json::to_string(&probed.commands).unwrap_or_default(),
                            )?;
                        }
                        Ok(())
                    });
                    if probed.signed_in { Probe::Heard } else { Probe::SignedOut }
                }
                Err(why) => Probe::Failed(format!("{why:#}")),
            };
            host.probes().insert(name, probe);
            host.tell(Change::Settings);
        })
    }

    /// The ways an agent installed here signs in: those its ACP server offers in a terminal, run as
    /// it runs now, and one through a program of its own.
    fn logins(&self, id: &str) -> Vec<Login> {
        let Some((name, server, prefer_global, cli_override)) = self.agents.start_with_cli_pref(id) else {
            return Vec::new();
        };
        let agent_env = self.agents.env_of(id);
        let kept = self.setting(&format!("{LOGINS}{name}"));
        let offered: Vec<TerminalLogin> = kept.and_then(|kept| serde_json::from_str(&kept).ok()).unwrap_or_default();
        let run = |login: TerminalLogin| {
            let mut env = agent_env.clone();
            env.extend(login.env);
            Login { way: login.way, argv: server.iter().cloned().chain(login.args).collect(), env }
        };
        offered
            .into_iter()
            .map(run)
            .chain(agent::own_login(id, &server, prefer_global, cli_override.as_deref()))
            .collect()
    }

    /// Runs one way an agent signs in, in a terminal of its own; once it ends, however it went, the
    /// agent is asked again.
    pub(super) async fn sign_in(self: &Arc<Self>, id: &str, way: &str, size: Cells) -> Result<Shell> {
        let Some(mut login) = self.logins(id).into_iter().find(|login| login.way.id == way) else {
            bail!("That way to sign in is not offered on this computer.")
        };
        icebow_link::active_subprocess_env().apply_map(&mut login.env);
        let folder = projects::home_dir().unwrap_or_else(|| self.shared.home().to_path_buf());
        let (line, terminals) = (terminals::line_of(&login.argv, &login.env), self.terminals.clone());
        let (shell, ran) = tokio::task::spawn_blocking(move || terminals.run_private(&folder, size, &line)).await??;
        let (host, id) = (Arc::downgrade(self), id.to_owned());
        tokio::spawn(async move {
            let Ok(_) = ran.await else { return };
            let Some(host) = host.upgrade() else { return };
            host.check(true);
            host.signed.notify_waiters();
            if let Some((name, server)) = host.agents.start(&id) {
                host.probe(name, server, host.agents.env_of(&id));
            }
        });
        Ok(shell)
    }

    fn probes(&self) -> MutexGuard<'_, HashMap<String, Probe>> {
        self.probes.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(super) fn install_agent(self: &Arc<Self>, id: &str) -> Result<()> {
        let (host, told) = (self.clone(), self.clone());
        let done = move || {
            host.tell(Change::Settings);
            host.probe_agents();
        };
        self.agents.install(id, move || told.tell(Change::Settings), done)
    }

    pub(super) async fn sign_out_agent(self: &Arc<Self>, id: &str) -> Result<()> {
        let name = self.agents.sign_out(id).await?;
        self.probes().insert(name, Probe::SignedOut);
        self.tell(Change::Settings);
        Ok(())
    }

    pub(super) async fn use_reset_ticket(self: &Arc<Self>, id: &str, ticket_id: Option<&str>) -> Result<()> {
        let _ = self.agents.use_reset_ticket(id, ticket_id).await?;
        self.tell(Change::Settings);
        Ok(())
    }

    pub(super) async fn uninstall_agent(self: &Arc<Self>, id: &str) -> Result<()> {
        let name = self.agents.uninstall(id).await?;
        self.probes().remove(&name);
        if self.choice() == id && self.agents.start(id).is_none() {
            let _ = self.unset_setting(AGENT);
        }
        self.tell(Change::Settings);
        if let Some((name, command)) = self.agents.start(id) {
            self.check(true);
            self.probe(name, command, self.agents.env_of(id));
        }
        Ok(())
    }

    pub(super) fn update_agents(self: &Arc<Self>) {
        let host = self.clone();
        self.agents.update(move || {
            let done = !host.agents.updating();
            host.tell(Change::Settings);
            if done {
                let host = host.clone();
                tokio::spawn(async move {
                    host.probe_agents_now(None).await;
                });
            }
        });
    }

    pub(super) fn keep_agents_up_to_date(self: &Arc<Self>) {
        let host = Arc::downgrade(self);
        self.agents.keep_up_to_date(move || {
            if let Some(host) = host.upgrade() {
                host.tell(Change::Settings);
            }
        });
    }

    pub(super) async fn set_async(&self, key: &str, value: &str, screen: Screen) -> Result<()> {
        match key {
            TAILSCALE_EMBEDDED => {
                if screen == Screen::Elsewhere {
                    bail!("A host's settings are changed on the host's own screen.");
                }
                let on = match value.trim().to_ascii_lowercase().as_str() {
                    "true" | "1" | "on" => true,
                    "false" | "0" | "off" | "" => false,
                    other => bail!("Built-in Tailscale must be on or off, not {other}."),
                };
                let listen = self.relays().as_deref() == Some("tailscale");
                self.pairing.set_tsnet_enabled(on, listen).await
            }
            TAILSCALE_LOGIN => {
                if screen == Screen::Elsewhere {
                    bail!("A host's settings are changed on the host's own screen.");
                }
                let req = if value.trim().is_empty() {
                    TailscaleLoginRequest::default()
                } else {
                    serde_json::from_str::<TailscaleLoginRequest>(value)
                        .map_err(|err| anyhow::anyhow!("Invalid Tailscale login request: {err}"))?
                };
                let listen = self.relays().as_deref() == Some("tailscale");
                self.pairing.tsnet_login(req, listen).await
            }
            TAILSCALE_LOGOUT => {
                if screen == Screen::Elsewhere {
                    bail!("A host's settings are changed on the host's own screen.");
                }
                self.pairing.tsnet_logout().await
            }
            _ => self.set(key, value, screen),
        }
    }

    pub(super) fn set(&self, key: &str, value: &str, screen: Screen) -> Result<()> {
        let value = value.trim();
        if let Some(option) = key.strip_prefix(OPTION) {
            return self.choose_option(option, value);
        }
        if key.starts_with(INSTRUCTION)
            || key.starts_with(INSTRUCTION_OFF)
            || key.starts_with(INSTRUCTION_DELETED)
            || key == OWN_WORDS
        {
            self.set_words(key, value)?;
            self.tell(Change::Settings);
            return Ok(());
        }
        if key == MACHINE_NOTE {
            let clean: String = value.split_whitespace().collect::<Vec<_>>().join(" ");
            if clean.chars().count() > MACHINE_NOTE_MAX {
                bail!("That note is too long: a computer's note is {MACHINE_NOTE_MAX} characters at most.");
            }
            if clean.is_empty() {
                self.unset_setting(MACHINE_NOTE)?;
            } else {
                self.set_setting(MACHINE_NOTE, &clean)?;
            }
            self.tell(Change::Settings);
            return Ok(());
        }
        if key == AUTO_FAILOVER {
            let res = match value {
                "true" | "1" | "on" => self.write_stamped(AUTO_FAILOVER, AUTO_FAILOVER_AT, Some("true")),
                "false" | "0" | "off" | "" => self.write_stamped(AUTO_FAILOVER, AUTO_FAILOVER_AT, None),
                other => bail!("Auto failover must be on or off, not {other}."),
            };
            if res.is_ok() {
                self.tell(Change::Settings);
            }
            return res;
        }
        if key == GITHUB {
            match value {
                "true" | "1" | "on" => self.unset_setting(GITHUB)?,
                "false" | "0" | "off" | "" => self.set_setting(GITHUB, "false")?,
                other => bail!("GitHub integration must be on or off, not {other}."),
            }
            self.tell(Change::Settings);
            return Ok(());
        }
        if key == COMPACT_AT {
            match value.parse::<u64>() {
                Ok(0) => self.write_stamped(COMPACT_AT, COMPACT_AT_TS, None)?,
                Ok(at @ 100_000..=1_000_000) => {
                    self.write_stamped(COMPACT_AT, COMPACT_AT_TS, Some(&at.to_string()))?;
                }
                _ => bail!("Compaction must be 100000 to 1000000 tokens, or 0 to leave it to the agent, not {value}."),
            }
            self.tell(Change::Settings);
            return Ok(());
        }
        if key == FAILOVER_ORDER {
            let mut ids = Vec::new();
            for part in value.split(',').map(str::trim).filter(|part| !part.is_empty()) {
                if !self.agents.knows(part) && self.profile(part).is_none() {
                    bail!("This host does not know an agent called {part}.");
                }
                if !ids.iter().any(|existing| existing == part) {
                    ids.push(part.to_owned());
                }
            }
            let joined = ids.join(",");
            let res = if joined.is_empty() {
                self.write_stamped(FAILOVER_ORDER, FAILOVER_ORDER_AT, None)
            } else {
                self.write_stamped(FAILOVER_ORDER, FAILOVER_ORDER_AT, Some(&joined))
            };
            if res.is_ok() {
                self.tell(Change::Settings);
            }
            return res;
        }
        if key == PINNED_DOCK {
            let mut keys = Vec::new();
            for part in value.split(',').map(str::trim).filter(|part| !part.is_empty()) {
                let Some((plugin_id, dock_id)) = part.split_once(':') else {
                    bail!("Pinned dock entry `{part}` must be formatted as `<plugin>:<dock_id>`.");
                };
                if !valid_plugin_id(plugin_id) || !valid_plugin_tool_name(dock_id) {
                    bail!("Pinned dock entry `{part}` contains an invalid plugin or dock id.");
                }
                if !keys.iter().any(|existing| existing == part) {
                    if keys.len() >= MAX_PINNED_DOCK_ITEMS {
                        bail!("You can pin at most {MAX_PINNED_DOCK_ITEMS} plugin apps to the dock.");
                    }
                    keys.push(part.to_owned());
                }
            }
            let prev_ts = self.setting(PINNED_DOCK_AT).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            let next_ts = bump_ms(prev_ts);
            let res = Settings::write(&self.shared, |s| {
                if keys.is_empty() {
                    s.unset(PINNED_DOCK)?;
                } else {
                    s.set(PINNED_DOCK, &keys.join(","))?;
                }
                s.set(PINNED_DOCK_AT, &next_ts.to_string())?;
                Ok(())
            });
            if res.is_ok() {
                self.tell(Change::Settings);
            }
            return res;
        }
        if key == KEEP_AWAKE {
            let Some(mode) = KeepAwake::parse(value) else {
                bail!("Keep awake must be off, while_busy, or always, not {value}.");
            };
            self.set_setting(KEEP_AWAKE, mode.as_str())?;
            self.sync_wake();
            self.tell(Change::Settings);
            return Ok(());
        }
        if let Some(id) = key.strip_prefix(AGENT_DISABLED) {
            if !self.agents.knows(id) && self.profile(id).is_none() {
                bail!("This host does not know an agent called {id}.");
            }
            if value == "true" || value == "1" {
                Settings::write(&self.shared, |s| {
                    s.set(key, "true")?;
                    if s.get(AGENT)?.as_deref() == Some(id) {
                        s.unset(AGENT)?;
                    }
                    Ok(())
                })?;
            } else {
                self.unset_setting(key)?;
            }
            return Ok(());
        }
        if screen == Screen::Elsewhere {
            bail!("A host's settings are changed on the host's own screen.")
        }
        if key == GUARDIAN {
            match value {
                "true" | "1" | "on" => self.write_stamped(GUARDIAN, GUARDIAN_AT, None)?,
                "false" | "0" | "off" | "" => self.write_stamped(GUARDIAN, GUARDIAN_AT, Some("false"))?,
                other => bail!("Guardian must be on or off, not {other}."),
            }
            self.tell(Change::Settings);
            return Ok(());
        }
        if let Some(id) = key.strip_prefix(AGENT_SOURCE) {
            if !self.agents.knows(id) {
                bail!("This host does not know an agent called {id}.");
            }
            let Some(source) = AgentSource::parse(value) else {
                bail!("Install source must be auto, global, managed, or custom, not {value}.");
            };
            if source.is_auto() {
                self.unset_setting(key)?;
            } else {
                self.set_setting(key, source.as_str())?;
            }
            self.sync_agent_prefs();
            self.agents.clear_runtime_state(Some(id));
            if let Some(name) = self.agents.name_of(id) {
                self.probes().remove(&name);
            }
            self.tell(Change::Settings);
            return Ok(());
        }
        if let Some(id) = key.strip_prefix(AGENT_PATH) {
            if !self.agents.knows(id) {
                bail!("This host does not know an agent called {id}.");
            }
            if value.is_empty() {
                self.unset_setting(key)?;
            } else {
                self.set_setting(key, value)?;
            }
            self.sync_agent_prefs();
            self.agents.clear_runtime_state(Some(id));
            if let Some(name) = self.agents.name_of(id) {
                self.probes().remove(&name);
            }
            self.tell(Change::Settings);
            return Ok(());
        }
        match key {
            NAME if value.is_empty() => self.unset_setting(NAME),
            NAME if value.chars().count() > HOST_NAME => {
                bail!("That name is too long: a computer's name is {HOST_NAME} characters at most.")
            }
            NAME => self.set_setting(NAME, value),
            AGENT => {
                let known = value == AGENT_AUTO || value == AGENT_CUSTOM;
                if !known && !self.agents.knows(value) && self.profile(value).is_none() {
                    bail!("This host does not know an agent called {value}.")
                }
                if value == AGENT_CUSTOM {
                    self.set_setting(AGENT, value)
                } else {
                    let prev = self.setting(AGENT_AT).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
                    let next = bump_ms(prev);
                    let res = Settings::write(&self.shared, |s| {
                        s.set(AGENT, value)?;
                        s.unset(AGENT_SYNCED)?;
                        s.set(AGENT_AT, &next.to_string())
                    });
                    if res.is_ok() {
                        self.tell(Change::Settings);
                    }
                    res
                }
            }
            COMMAND => self.set_setting(COMMAND, value),
            PREFER_GLOBAL_AGENTS => {
                match value {
                    "true" | "1" | "on" => self.unset_setting(PREFER_GLOBAL_AGENTS)?,
                    "false" | "0" | "off" | "" => self.set_setting(PREFER_GLOBAL_AGENTS, "false")?,
                    other => bail!("Install priority must be on or off, not {other}."),
                }
                self.sync_agent_prefs();
                self.agents.clear_runtime_state(None);
                self.probes().clear();
                self.tell(Change::Settings);
                Ok(())
            }
            ALLOW_TUNNELS => {
                match value {
                    "true" | "1" | "on" => self.set_setting(ALLOW_TUNNELS, "true")?,
                    "false" | "0" | "off" | "" => self.unset_setting(ALLOW_TUNNELS)?,
                    other => bail!("Allow tunnels must be on or off, not {other}."),
                }
                self.tell(Change::Settings);
                Ok(())
            }
            RELAYS => self.set_relays(value),
            TAILSCALE_EMBEDDED | TAILSCALE_LOGIN | TAILSCALE_LOGOUT => {
                bail!("Tailscale settings must be applied asynchronously.")
            }
            PROXY => self.set_proxy_value(value),
            PROXY_MODE => {
                let Some(mode) = ProxyMode::parse(value) else {
                    bail!("Proxy mode must be system, none, or custom, not {value}.");
                };
                let mut current = self.proxy();
                current.mode = mode;
                self.save_proxy(current)
            }
            PROXY_URL => {
                let mut current = self.proxy();
                current.url = value.to_owned();
                self.save_proxy(current)
            }
            PROXY_NO_PROXY => {
                let mut current = self.proxy();
                current.no_proxy = value.to_owned();
                self.save_proxy(current)
            }
            ERRAND_DEFAULTS_ONLY => {
                match value {
                    "true" | "1" | "on" => self.set_setting(ERRAND_DEFAULTS_ONLY, "true")?,
                    "false" | "0" | "off" | "" => self.unset_setting(ERRAND_DEFAULTS_ONLY)?,
                    other => bail!("Agent model guardrail must be on or off, not {other}."),
                }
                self.tell(Change::Settings);
                Ok(())
            }
            BRING_IN_NEW => match value {
                "true" | "1" | "on" => self.set_setting(BRING_IN_NEW, "true"),
                "false" | "0" | "off" | "" => self.unset_setting(BRING_IN_NEW),
                other => bail!("Bringing in new sessions must be on or off, not {other}."),
            },
            _ => bail!("This host has no setting called {key}. It may need updating."),
        }
    }
}

/// Merges incoming ACP config options with previously cached options so a degraded cold-start or
/// network/region-blocked payload that omits `Model` does not wipe the host's cached model,
/// effort, or tier-gated mode choices (such as Antigravity's `auto` mode). When `incoming` does
/// include a `Model` option, it replaces the cached list wholesale so model-dependent options stay
/// accurate.
fn merge_kept_options(existing: Vec<AgentOption>, incoming: &[AgentOption]) -> Vec<AgentOption> {
    let incoming_has_model = incoming.iter().any(|opt| opt.kind() == Some(OptionKind::Model));
    if incoming_has_model {
        return incoming.to_vec();
    }
    let existing_had_model = existing.iter().any(|opt| opt.kind() == Some(OptionKind::Model));
    let incoming_has_effort = incoming.iter().any(|opt| opt.kind() == Some(OptionKind::Effort));
    let mut merged: Vec<AgentOption> = existing
        .iter()
        .filter(|opt| {
            let keep = opt.kind() == Some(OptionKind::Model)
                || (!incoming_has_effort && opt.kind() == Some(OptionKind::Effort));
            keep && !incoming.iter().any(|next| next.id == opt.id)
        })
        .cloned()
        .collect();
    for next in incoming {
        if existing_had_model
            && let Some(prev) = existing.iter().find(|opt| opt.id == next.id)
            && prev.choices.len() > next.choices.len()
            && next.choices.iter().all(|c| prev.choices.iter().any(|p| p.value == c.value))
        {
            let mut kept = prev.clone();
            if !next.current.is_empty() && kept.choices.iter().any(|c| c.value == next.current) {
                kept.current = next.current.clone();
            }
            merged.push(kept);
        } else {
            merged.push(next.clone());
        }
    }
    merged
}

/// Merges config options reported by a live session into the host's cached option catalog without
/// letting one session's active override (such as switching that session to `auto` or `plan` mode)
/// overwrite the agent's fresh-session `current` default seen by Settings and new sessions.
fn merge_live_options(existing: Vec<AgentOption>, incoming: &[AgentOption]) -> Vec<AgentOption> {
    let mut merged = merge_kept_options(existing.clone(), incoming);
    for option in &mut merged {
        if let Some(prev) = existing.iter().find(|opt| opt.id == option.id)
            && !prev.current.is_empty()
            && option.choices.iter().any(|choice| choice.value == prev.current)
        {
            option.current = prev.current.clone();
        }
    }
    merged
}

#[cfg(test)]
mod tests;
