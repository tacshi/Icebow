use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use anyhow::{Result, anyhow, bail};
use icebow_proto::{AgentOffer, AgentQuota, AgentSource, Fetched, PinnedRelease};

use super::{
    account::{self, Account},
    codex,
    install::{ACP_REGISTRY, CLAUDE_CODE, Installed, Listing, Lists, Offered, claude_code, newer},
    on_path::{look_again, on_path},
    quota,
};
use crate::machine::program::is_executable;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownAgent {
    pub id: String,
    pub name: String,
    pub command: Vec<String>,
    pub found: bool,
    pub listed: Option<Listing>,
}

/// Where Google's own installer of `agy` reads which release is the latest, for each kind of
/// computer.
const AGY_RELEASES: &str = "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests";

/// Canonical `(id, display_name)` pairs for all built-in ACP agents, usable without probing `PATH`.
const BUILTIN_PROVIDERS: &[(&str, &str)] = &[
    ("claude-agent-acp", "Claude Code"),
    ("codex-acp", "Codex"),
    ("agy", "agy"),
    ("opencode", "OpenCode"),
    ("grok", "Grok Build"),
    ("copilot", "GitHub Copilot"),
    ("pi-acp", "Pi"),
    ("droid", "Factory Droid"),
    ("amp-acp", "Amp"),
    ("traecli", "Trae"),
    ("omp", "OMP"),
    ("kiro-cli", "Kiro"),
    ("qwen", "Qwen Code"),
    ("kimi", "Kimi Code"),
    ("cline", "Cline"),
    ("auggie", "Auggie"),
    ("kilo", "Kilo Code"),
    ("junie", "Junie"),
    ("vibe-acp", "Mistral Vibe"),
    ("devin", "Devin"),
];

impl KnownAgent {
    /// Resolves a built-in provider ID, display name, or `@handle` alias (e.g. `"codex"` ->
    /// `"codex-acp"`, `"claude"` -> `"claude-agent-acp"`) without probing `PATH`.
    pub fn canonical_id(wanted: &str) -> Option<&'static str> {
        let wanted = wanted.trim();
        if wanted.is_empty() {
            return None;
        }
        icebow_proto::find_provider(BUILTIN_PROVIDERS.iter().copied(), wanted, |&(id, name)| (id, name))
            .map(|(id, _)| id)
    }

    /// Each agent Icebow knows: its id (also the folder its copies go in, and the name Icebow gives
    /// a program it gets alone), its name, the command that runs the person's own install, and
    /// where Icebow gets copies of it. Claude Code's and Codex's ACP servers are in the ACP
    /// registry. Antigravity's there is a server of its own, signed in apart from `agy` and only
    /// through ACP `authenticate`, which Icebow does not call, so Icebow's copy of Antigravity is
    /// `agy` itself, from Google's releases as its installer gets it, and shares the person's
    /// sign-in to `agy`, which is kept with the system's passwords. Those only looked for on the
    /// computer are ones Icebow cannot get safely: they are not in the registry, or it gives no
    /// checksum of their downloads.
    pub fn known() -> Vec<KnownAgent> {
        let registry = |id: &str| Listing::Registry { registry: ACP_REGISTRY.to_owned(), id: id.to_owned() };
        let agy = Listing::Releases {
            manifests: AGY_RELEASES.to_owned(),
            packed: "antigravity".to_owned(),
            args: vec!["acp".to_owned()],
        };
        let known = |id: &str, name: &str, command: &[&str], listed: Option<Listing>| KnownAgent {
            id: id.to_owned(),
            name: name.to_owned(),
            command: command.iter().map(|part| (*part).to_owned()).collect(),
            found: command.first().is_some_and(|program| on_path(program).is_some()),
            listed,
        };
        let listed = |id: &str, name: &str, command: &[&str], listing: Listing| known(id, name, command, Some(listing));
        let local = |id: &str, name: &str, command: &[&str]| known(id, name, command, None);
        vec![
            listed("claude-agent-acp", "Claude Code", &["claude-agent-acp"], registry("claude-acp")),
            listed("codex-acp", "Codex", &["codex-acp"], registry("codex-acp")),
            listed("agy", "agy", &["agy", "acp"], agy),
            listed("opencode", "OpenCode", &["opencode", "acp"], registry("opencode")),
            listed("grok", "Grok Build", &["grok", "agent", "stdio"], registry("grok-build")),
            listed("copilot", "GitHub Copilot", &["copilot", "--acp"], registry("github-copilot-cli")),
            listed("pi-acp", "Pi", &["pi-acp"], registry("pi-acp")),
            listed(
                "droid",
                "Factory Droid",
                &["droid", "exec", "--output-format", "acp-daemon"],
                registry("factory-droid"),
            ),
            listed("amp-acp", "Amp", &["amp-acp"], registry("amp-acp")),
            local("traecli", "Trae", &["traecli", "acp", "serve"]),
            local("omp", "OMP", &["omp", "acp"]),
            listed("kiro-cli", "Kiro", &["kiro-cli", "acp"], registry("kiro")),
            listed("qwen", "Qwen Code", &["qwen", "--acp"], registry("qwen-code")),
            listed("kimi", "Kimi Code", &["kimi", "acp"], registry("kimi-code")),
            listed("cline", "Cline", &["cline", "--acp"], registry("cline")),
            listed("auggie", "Auggie", &["auggie", "--acp"], registry("auggie")),
            listed("kilo", "Kilo Code", &["kilo", "acp"], registry("kilo")),
            local("junie", "Junie", &["junie", "--acp=true"]),
            listed("vibe-acp", "Mistral Vibe", &["vibe-acp"], registry("mistral-vibe")),
            local("devin", "Devin", &["devin", "acp"]),
        ]
    }
}

/// Whether a command line names this id as a word of its own: `/usr/local/bin/agy acp` and
/// `@agentclientprotocol/codex-acp@2.12.1` do, `/Users/agyeman/bin/tool` does not.
fn names(line: &str, id: &str) -> bool {
    let apart = |letter: Option<char>| !letter.is_some_and(char::is_alphanumeric);
    line.match_indices(id)
        .any(|(at, _)| apart(line[..at].chars().next_back()) && apart(line[at + id.len()..].chars().next()))
}

pub(crate) fn command_line(written: &str) -> Option<Vec<String>> {
    let written = written.trim();
    let listed = serde_json::from_str::<Vec<String>>(written).ok();
    let parts = listed.unwrap_or_else(|| written.split_whitespace().map(str::to_owned).collect());
    (!parts.is_empty()).then_some(parts)
}

const FRESH: Duration = Duration::from_secs(60 * 60);
/// How long what the agents said of their sign-in stands before a look at Settings asks again.
const CHECKED_FOR: Duration = Duration::from_secs(60);
/// Minimum interval between automatic quota refreshes for a single agent.
const QUOTA_FRESH: Duration = Duration::from_secs(5 * 60);
/// Minimum interval between post-turn debounced quota refreshes for a single agent.
const QUOTA_TURN_DEBOUNCE: Duration = Duration::from_secs(60);
const SETTLING: Duration = Duration::from_secs(60);
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// Host- and agent-level install source preferences controlling whether Icebow runs globally
/// installed binaries on PATH, Icebow's managed copies, or explicit custom paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentPrefs {
    pub prefer_global: bool,
    pub sources: HashMap<String, AgentSource>,
    pub custom_paths: HashMap<String, String>,
    /// The Claude Agent SDK release whose Claude Code each agent that lets the person choose one
    /// runs in Icebow's copy: a version, or `latest`.
    pub pins: HashMap<String, String>,
}

impl Default for AgentPrefs {
    fn default() -> Self {
        Self { prefer_global: true, sources: HashMap::new(), custom_paths: HashMap::new(), pins: HashMap::new() }
    }
}

const CLAUDE_CODE_EXECUTABLE_ENV: &str = "CLAUDE_CODE_EXECUTABLE";

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedStart {
    command: Vec<String>,
    env: BTreeMap<String, String>,
    configured_source: AgentSource,
    active_source: AgentSource,
    active_path: String,
    prefer_global_cli: bool,
    /// Underlying CLI binary path injected into an ACP adapter via `CODEX_PATH` /
    /// `CLAUDE_CODE_EXECUTABLE` when bridging the user's own CLI through an adapter.
    cli_override: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AgentResolution {
    global_found: bool,
    global_path: String,
    needs_adapter: bool,
    resolved: Option<ResolvedStart>,
}

struct CustomCommand {
    program: String,
    command: Vec<String>,
    bare_executable: bool,
}

fn is_bare_program(program: &str) -> bool {
    Path::new(program).components().count() == 1 && !program.contains(['/', '\\'])
}

/// Environment variable honored by an ACP adapter to run a specific underlying CLI binary instead
/// of its bundled copy (`codex-acp` → `CODEX_PATH`, `claude-agent-acp` → `CLAUDE_CODE_EXECUTABLE`).
fn cli_override_env(id: &str) -> Option<&'static str> {
    match id {
        account::CODEX => Some(codex::CODEX_PATH_ENV),
        account::CLAUDE => Some(CLAUDE_CODE_EXECUTABLE_ENV),
        _ => None,
    }
}

/// Resolves the user's own underlying CLI binary on PATH for adapter-backed agents (`codex` for
/// `codex-acp`, `claude` for `claude-agent-acp`).
fn resolve_global_cli(id: &str) -> Option<String> {
    match id {
        account::CODEX => codex::global_codex_cli(),
        account::CLAUDE => on_path("claude").map(|path| path.to_string_lossy().into_owned()),
        _ => None,
    }
}

/// Whether a bare executable path given for `Custom` source points to the underlying CLI binary
/// rather than the ACP adapter itself (e.g. `/opt/homebrew/bin/codex` instead of `codex-acp`).
fn is_underlying_cli_path(id: &str, program: &str) -> bool {
    match id {
        account::CODEX => codex::is_codex_cli(Path::new(program)),
        account::CLAUDE => Path::new(program)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .is_some_and(|stem| stem.eq_ignore_ascii_case("claude")),
        _ => false,
    }
}

/// Resolves a known agent's globally installed binary on PATH (or honors test fixtures with
/// explicit paths).
fn resolve_global(agent: &KnownAgent) -> Option<(String, Vec<String>)> {
    let program = agent.command.first()?;
    if is_bare_program(program) {
        if let Some(resolved) = on_path(program) {
            let path = resolved.to_string_lossy().into_owned();
            let mut command = Vec::with_capacity(agent.command.len());
            command.push(path.clone());
            command.extend(agent.command[1..].iter().cloned());
            return Some((path, command));
        }
        // Synthetic unit-test fixtures (unlisted + bare name + found: true) keep working even
        // when the fake binary is not on PATH; real installable catalog agents require PATH.
        if agent.listed.is_none() && agent.found {
            return Some((program.clone(), agent.command.clone()));
        }
        return None;
    }
    agent.found.then(|| (program.clone(), agent.command.clone()))
}

/// Resolves a user-supplied custom binary path (or command line) for a known agent. When only a
/// single executable path/program is given, appends the known agent's default ACP arguments.
fn resolve_custom(agent: &KnownAgent, raw: &str) -> Option<CustomCommand> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let direct = Path::new(raw);
    if is_executable(direct) {
        let mut command = Vec::with_capacity(agent.command.len().max(1));
        command.push(raw.to_owned());
        command.extend(agent.command.get(1..).unwrap_or_default().iter().cloned());
        return Some(CustomCommand { program: raw.to_owned(), command, bare_executable: true });
    }
    let parts = command_line(raw)?;
    let (program, explicit_args) = parts.split_first()?;
    let resolved = if is_bare_program(program) {
        on_path(program)?.to_string_lossy().into_owned()
    } else if is_executable(Path::new(program)) {
        program.clone()
    } else {
        return None;
    };
    let mut command = vec![resolved.clone()];
    if explicit_args.is_empty() {
        command.extend(agent.command.get(1..).unwrap_or_default().iter().cloned());
    } else {
        command.extend(explicit_args.iter().cloned());
    }
    Some(CustomCommand { program: resolved, command, bare_executable: explicit_args.is_empty() })
}

fn resolve_agent_with(
    agent: &KnownAgent,
    installed: Option<&Installed>,
    prefs: &AgentPrefs,
    global_cli: Option<&str>,
    custom_is_cli: impl Fn(&str) -> bool,
    newer_codex: impl Fn(&[String], &Path) -> Option<String>,
) -> AgentResolution {
    let global_adapter = resolve_global(agent);
    let managed = installed.map(|i| (i.command.first().cloned().unwrap_or_default(), i.command.clone(), i.env.clone()));
    let configured = prefs.sources.get(&agent.id).copied().unwrap_or(AgentSource::Auto);
    let (global_found, global_path) = match (&global_adapter, global_cli) {
        (Some((path, _)), _) => (true, path.clone()),
        (None, Some(cli)) => (true, cli.to_owned()),
        (None, None) => (false, String::new()),
    };
    let make = |active_source: AgentSource,
                (active_path, command, env): (String, Vec<String>, BTreeMap<String, String>),
                cli_override: Option<String>| {
        ResolvedStart {
            command,
            env,
            configured_source: configured,
            active_source,
            active_path,
            prefer_global_cli: match active_source {
                AgentSource::Global | AgentSource::Custom => true,
                AgentSource::Managed => false,
                AgentSource::Auto => prefs.prefer_global,
            },
            cli_override,
        }
    };
    let with_empty = |(path, command): (String, Vec<String>)| (path, command, BTreeMap::new());
    let bridge =
        |active_source: AgentSource,
         (_, command, env): (String, Vec<String>, BTreeMap<String, String>),
         cli_path: String| { make(active_source, (cli_path.clone(), command, env), Some(cli_path)) };
    let mut needs_adapter = false;
    let resolved = match configured {
        AgentSource::Auto => {
            if prefs.prefer_global {
                if let Some(g) = global_adapter.clone() {
                    Some(make(AgentSource::Global, with_empty(g), None))
                } else if let Some(m) = managed {
                    if agent.id == account::CODEX
                        && let Some(cli) = global_cli
                        && let Some(newer_path) = newer_codex(&m.1, Path::new(cli))
                    {
                        Some(bridge(AgentSource::Global, m, newer_path))
                    } else {
                        Some(make(AgentSource::Managed, m, None))
                    }
                } else {
                    needs_adapter = global_cli.is_some() && agent.listed.is_some();
                    None
                }
            } else if let Some(m) = managed {
                Some(make(AgentSource::Managed, m, None))
            } else if let Some(g) = global_adapter.clone() {
                Some(make(AgentSource::Global, with_empty(g), None))
            } else {
                needs_adapter = global_cli.is_some() && agent.listed.is_some();
                None
            }
        }
        AgentSource::Global => {
            if let Some(g) = global_adapter.clone() {
                Some(make(AgentSource::Global, with_empty(g), None))
            } else if let Some(cli) = global_cli {
                if let Some(m) = managed {
                    Some(bridge(AgentSource::Global, m, cli.to_owned()))
                } else {
                    needs_adapter = agent.listed.is_some();
                    None
                }
            } else {
                None
            }
        }
        AgentSource::Managed => managed.map(|m| make(AgentSource::Managed, m, None)),
        AgentSource::Custom => {
            let raw = prefs.custom_paths.get(&agent.id).map(String::as_str).unwrap_or_default();
            match resolve_custom(agent, raw) {
                Some(custom)
                    if custom.bare_executable
                        && cli_override_env(&agent.id).is_some()
                        && custom_is_cli(&custom.program) =>
                {
                    let adapter = if prefs.prefer_global {
                        global_adapter.clone().map(with_empty).or(managed)
                    } else {
                        managed.or_else(|| global_adapter.clone().map(with_empty))
                    };
                    if let Some(adapter) = adapter {
                        Some(bridge(AgentSource::Custom, adapter, custom.program))
                    } else {
                        needs_adapter = agent.listed.is_some();
                        None
                    }
                }
                Some(custom) => Some(make(AgentSource::Custom, with_empty((custom.program, custom.command)), None)),
                None => None,
            }
        }
    };
    AgentResolution { global_found, global_path, needs_adapter, resolved }
}

/// Whether Icebow's copy of agent `id` may run a release of the program it drives that the person
/// chose, in place of the one it was built with: Claude Code's ACP adapter runs any Claude Code.
pub(crate) fn pins_release(id: &str) -> bool {
    id == account::CLAUDE
}

/// What deciding how an agent starts reads of what stands, taken out so that the lock is not held
/// while Icebow looks for programs.
struct Starting {
    installed: Option<Installed>,
    prefs: AgentPrefs,
    /// The program of the release the person chose for Icebow's copy to run, once it is here.
    pinned: Option<String>,
}

fn resolve_agent_live(agent: &KnownAgent, starting: &Starting) -> AgentResolution {
    let global_cli = resolve_global_cli(&agent.id);
    let resolution = resolve_agent_with(
        agent,
        starting.installed.as_ref(),
        &starting.prefs,
        global_cli.as_deref(),
        |program| is_underlying_cli_path(&agent.id, program),
        codex::newer_global_codex_with,
    );
    run_pinned(resolution, starting.pinned.as_deref())
}

/// Has Icebow's copy run the `pinned` program when it starts as it is: a program of the person's
/// own it was bridged to stays.
fn run_pinned(mut resolution: AgentResolution, pinned: Option<&str>) -> AgentResolution {
    if let Some(resolved) = &mut resolution.resolved
        && resolved.active_source == AgentSource::Managed
        && resolved.cli_override.is_none()
    {
        resolved.cli_override = pinned.map(str::to_owned);
    }
    resolution
}

fn apply_cli_override_env(
    id: &str,
    resolved: &ResolvedStart,
    env: &mut BTreeMap<String, String>,
    host_env_value: Option<&std::ffi::OsStr>,
) {
    let Some(var) = cli_override_env(id) else {
        return;
    };
    let Some(cli_path) = resolved.cli_override.as_deref() else {
        return;
    };
    if env.contains_key(var) {
        return;
    }
    if resolved.configured_source != AgentSource::Custom && host_env_value.is_some_and(|v| !v.is_empty()) {
        return;
    }
    env.insert(var.to_owned(), cli_path.to_owned());
}

fn apply_codex_path_env(
    id: &str,
    resolved: &ResolvedStart,
    env: &mut BTreeMap<String, String>,
    host_codex_path: Option<&std::ffi::OsStr>,
    find_newer: impl FnOnce(&[String]) -> Option<String>,
) {
    if id != account::CODEX
        || resolved.configured_source == AgentSource::Managed
        || env.contains_key(codex::CODEX_PATH_ENV)
        || host_codex_path.is_some_and(|v| !v.is_empty())
    {
        return;
    }
    if let Some(global_codex) = find_newer(&resolved.command) {
        env.insert(codex::CODEX_PATH_ENV.to_owned(), global_codex);
    }
}

fn effective_prefer_global_cli(id: &str, resolved: &ResolvedStart) -> bool {
    resolved.prefer_global_cli
        || (id == account::CODEX
            && resolved.configured_source != AgentSource::Managed
            && codex::newer_global_codex(&resolved.command).is_some())
}

/// Where Icebow keeps the release of the program agent `id` drives that the person chose: apart from
/// Icebow's copies of the agent, which forget any folder not theirs.
fn pin_folder(agents: &Path, id: &str) -> PathBuf {
    agents.join(format!("{id}-pinned"))
}

pub(crate) struct Agents {
    known: Vec<KnownAgent>,
    folder: PathBuf,
    now: Mutex<Standing>,
}

#[derive(Default)]
struct Standing {
    installed: HashMap<String, Installed>,
    offered: HashMap<String, Offered>,
    installing: HashSet<String>,
    /// How much of its download has arrived, for each agent installing.
    fetched: HashMap<String, Fetched>,
    trouble: HashMap<String, String>,
    looked: Option<Instant>,
    updating: bool,
    accounts: HashMap<String, Account>,
    quotas: HashMap<String, AgentQuota>,
    quota_unsupported: HashSet<String>,
    quota_checked: HashMap<String, Instant>,
    checked: Option<Instant>,
    checked_ms: u64,
    prefs: AgentPrefs,
    /// The release of the program each agent drives that Icebow keeps for its copy to run, as the
    /// person chose.
    pins: HashMap<String, Installed>,
    /// The agents whose chosen release Icebow is getting.
    pinning: HashSet<String>,
    /// Why the release chosen for each agent could not be got.
    pin_trouble: HashMap<String, String>,
}

impl Standing {
    fn starting(&self, id: &str) -> Starting {
        let pinned = self.pinned(id).and_then(|kept| kept.command.first().cloned());
        Starting { installed: self.installed.get(id).cloned(), prefs: self.prefs.clone(), pinned }
    }

    /// The release Icebow keeps of what the person chose for its copy of `id` to run: the one
    /// they named, or the latest Icebow has got when they chose the latest.
    fn pinned(&self, id: &str) -> Option<&Installed> {
        let asked = self.prefs.pins.get(id)?;
        self.pins.get(id).filter(|kept| asked == "latest" || kept.version == *asked)
    }
}

impl Agents {
    pub(crate) fn open(home: &Path, known: Vec<KnownAgent>) -> Arc<Agents> {
        let folder = home.join("agents");
        let installed = known
            .iter()
            .filter(|agent| agent.listed.is_some())
            .filter_map(|agent| Some((agent.id.clone(), Installed::kept(&folder.join(&agent.id))?)))
            .collect();
        let pins = known
            .iter()
            .filter(|agent| pins_release(&agent.id))
            .filter_map(|agent| Some((agent.id.clone(), Installed::kept(&pin_folder(&folder, &agent.id))?)))
            .collect();
        let now = Mutex::new(Standing { installed, pins, ..Standing::default() });
        Arc::new(Agents { known, folder, now })
    }

    fn now(&self) -> MutexGuard<'_, Standing> {
        self.now.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn set_prefs(&self, prefs: AgentPrefs) {
        self.now().prefs = prefs;
    }

    pub(crate) fn clear_runtime_state(&self, id: Option<&str>) {
        let mut now = self.now();
        match id {
            Some(id) => {
                now.accounts.remove(id);
                now.quotas.remove(id);
                now.quota_unsupported.remove(id);
                now.quota_checked.remove(id);
            }
            None => {
                now.accounts.clear();
                now.quotas.clear();
                now.quota_unsupported.clear();
                now.quota_checked.clear();
                now.checked = None;
            }
        }
        look_again();
    }

    pub(crate) fn name_of(&self, id: &str) -> Option<String> {
        self.known.iter().find(|agent| agent.id == id).map(|agent| agent.name.clone())
    }

    fn resolve(&self, agent: &KnownAgent) -> Option<ResolvedStart> {
        let starting = self.now().starting(&agent.id);
        resolve_agent_live(agent, &starting).resolved
    }

    fn started(&self, agent: &KnownAgent) -> Option<(String, Vec<String>)> {
        let resolved = self.resolve(agent)?;
        Some((agent.name.clone(), resolved.command))
    }

    pub(crate) fn start(&self, id: &str) -> Option<(String, Vec<String>)> {
        self.started(self.known.iter().find(|agent| agent.id == id)?)
    }

    pub(crate) fn start_with_cli_pref(&self, id: &str) -> Option<(String, Vec<String>, bool, Option<String>)> {
        let agent = self.known.iter().find(|agent| agent.id == id)?;
        let resolved = self.resolve(agent)?;
        let prefer_global = effective_prefer_global_cli(id, &resolved);
        Some((agent.name.clone(), resolved.command, prefer_global, resolved.cli_override))
    }

    pub(crate) fn env_of(&self, id: &str) -> BTreeMap<String, String> {
        let Some(resolved) = self.known.iter().find(|agent| agent.id == id).and_then(|agent| self.resolve(agent))
        else {
            return BTreeMap::new();
        };
        let mut env = resolved.env.clone();
        if let Some(var) = cli_override_env(id) {
            let host_value = std::env::var_os(var);
            apply_cli_override_env(id, &resolved, &mut env, host_value.as_deref());
        }
        let host_codex_path = std::env::var_os(codex::CODEX_PATH_ENV);
        apply_codex_path_env(id, &resolved, &mut env, host_codex_path.as_deref(), codex::newer_global_codex);
        env
    }

    pub(crate) fn can_sign_out(&self, id: &str) -> bool {
        self.start_with_cli_pref(id).is_some_and(|(_, server, prefer_global, cli_override)| {
            account::can_sign_out(id, &server, prefer_global, cli_override.as_deref())
        })
    }

    pub(crate) async fn sign_out(&self, id: &str) -> Result<String> {
        let Some((name, server, prefer_global, cli_override)) = self.start_with_cli_pref(id) else {
            bail!("That agent is not installed on this computer.");
        };
        account::sign_out(id, &server, prefer_global, cli_override.as_deref()).await?;
        let mut now = self.now();
        now.accounts.insert(id.to_owned(), Account { signed_in: Some(false), who: String::new() });
        now.quotas.remove(id);
        now.quota_unsupported.remove(id);
        now.quota_checked.remove(id);
        Ok(name)
    }

    pub(crate) async fn use_reset_ticket(&self, id: &str, ticket_id: Option<&str>) -> Result<String> {
        let Some((name, server, prefer_global, cli_override)) = self.start_with_cli_pref(id) else {
            bail!("That agent is not installed on this computer.");
        };
        let refreshed = quota::use_reset_ticket(id, &server, prefer_global, cli_override.as_deref(), ticket_id).await?;
        let mut now = self.now();
        if let Some(snapshot) = refreshed {
            now.quotas.insert(id.to_owned(), snapshot);
            now.quota_checked.insert(id.to_owned(), Instant::now());
        } else {
            now.quota_checked.remove(id);
        }
        Ok(name)
    }

    pub(crate) async fn uninstall(&self, id: &str) -> Result<String> {
        let Some(agent) = self.known.iter().find(|agent| agent.id == id) else {
            bail!("This host does not know an agent called {id}.");
        };
        let name = agent.name.clone();
        {
            let now = self.now();
            if now.installing.contains(id) {
                bail!("{name} is installing right now.");
            }
            if !now.installed.contains_key(id) {
                bail!("Only Icebow\u{2019}s own copy of {name} can be uninstalled here.");
            }
        }
        let dir = self.folder.join(id);
        if dir.exists() {
            tokio::fs::remove_dir_all(&dir).await?;
        }
        let _ = tokio::fs::remove_dir_all(pin_folder(&self.folder, id)).await;
        let mut now = self.now();
        now.installed.remove(id);
        now.pins.remove(id);
        now.trouble.remove(id);
        now.fetched.remove(id);
        now.accounts.remove(id);
        now.quotas.remove(id);
        now.quota_unsupported.remove(id);
        now.quota_checked.remove(id);
        Ok(name)
    }

    pub(crate) fn knows(&self, id: &str) -> bool {
        self.known.iter().any(|agent| agent.id == id)
    }

    pub(crate) fn called(&self, line: &str) -> Option<String> {
        self.known.iter().find(|agent| names(line, &agent.id)).map(|agent| agent.name.clone())
    }

    pub(crate) fn offers(&self) -> Vec<AgentOffer> {
        let starting: Vec<Starting> = {
            let now = self.now();
            self.known.iter().map(|agent| now.starting(&agent.id)).collect()
        };
        let resolutions: Vec<AgentResolution> =
            self.known.iter().zip(&starting).map(|(agent, starting)| resolve_agent_live(agent, starting)).collect();
        let now = self.now();
        let offer = |(agent, resolution): (&KnownAgent, AgentResolution)| {
            let installed = now.installed.get(&agent.id);
            let version = installed.map(|installed| installed.version.clone()).unwrap_or_default();
            let offered = now.offered.get(&agent.id);
            let latest = offered.filter(|offered| installed.is_none() || newer(&offered.version, &version));
            let source = now.prefs.sources.get(&agent.id).copied().unwrap_or(AgentSource::Auto);
            let custom_path = now.prefs.custom_paths.get(&agent.id).cloned().unwrap_or_default();
            let pinned = now.pinned(&agent.id);
            let running_pinned = resolution.resolved.as_ref().is_some_and(|resolved| {
                resolved.active_source == AgentSource::Managed
                    && resolved.cli_override.as_ref() == pinned.and_then(|kept| kept.command.first())
            });
            let pinned = pins_release(&agent.id).then(|| PinnedRelease {
                asked: now.prefs.pins.get(&agent.id).cloned().unwrap_or_default(),
                running: pinned.filter(|_| running_pinned).map(|kept| kept.version.clone()).unwrap_or_default(),
                fetching: now.pinning.contains(&agent.id),
                trouble: now.pin_trouble.get(&agent.id).cloned().unwrap_or_default(),
            });
            let (found, active_source, active_path) = match resolution.resolved {
                Some(resolved) => (true, resolved.active_source, resolved.active_path),
                None => (false, AgentSource::Auto, String::new()),
            };
            AgentOffer {
                id: agent.id.clone(),
                name: agent.name.clone(),
                found,
                version,
                latest: latest.map(|offered| offered.version.clone()).unwrap_or_default(),
                // Some have no package for this system, which is known once the registry has answered.
                installable: agent.listed.is_some() && offered.is_none_or(Offered::has_package),
                installing: now.installing.contains(&agent.id),
                fetched: now.fetched.get(&agent.id).copied(),
                trouble: now.trouble.get(&agent.id).cloned().unwrap_or_default(),
                signed_in: now.accounts.get(&agent.id).and_then(|account| account.signed_in),
                account: now.accounts.get(&agent.id).map(|account| account.who.clone()).unwrap_or_default(),
                quota: now.quotas.get(&agent.id).cloned(),
                quota_supported: quota::supports(&agent.id) && !now.quota_unsupported.contains(&agent.id),
                global_found: resolution.global_found,
                global_path: resolution.global_path,
                source,
                active_source,
                custom_path,
                active_path,
                needs_adapter: resolution.needs_adapter,
                pinned,
                ..AgentOffer::default()
            }
        };
        self.known.iter().zip(resolutions).map(offer).collect()
    }

    /// Who the agent `id` says is signed in, asked now, for an agent here that says.
    pub(crate) async fn account(&self, id: &str) -> Option<Account> {
        let (_, server, prefer_global, cli_override) = self.start_with_cli_pref(id)?;
        let account = account::ask(id, &server, prefer_global, cli_override.as_deref()).await;
        match &account {
            Some(said) => self.now().accounts.insert(id.to_owned(), said.clone()),
            None => self.now().accounts.remove(id),
        };
        account
    }

    /// When the agents last said whether they are signed in.
    pub(crate) fn checked_ms(&self) -> u64 {
        self.now().checked_ms
    }

    /// Asks each agent here that says it who is signed in and its remaining quota: again only after
    /// a minute, unless `again`. `news` follows once they answered.
    pub(crate) fn check(self: &Arc<Self>, again: bool, news: impl FnOnce() + Send + 'static) {
        {
            let mut now = self.now();
            if !again && now.checked.is_some_and(|checked| checked.elapsed() < CHECKED_FOR) {
                return;
            }
            now.checked = Some(Instant::now());
        }
        let agents = self.clone();
        tokio::spawn(async move {
            let candidates: Vec<(KnownAgent, Starting, bool)> = {
                let now = agents.now();
                agents
                    .known
                    .iter()
                    .map(|agent| {
                        let stale_quota =
                            again || now.quota_checked.get(&agent.id).is_none_or(|at| at.elapsed() >= QUOTA_FRESH);
                        (agent.clone(), now.starting(&agent.id), stale_quota)
                    })
                    .collect()
            };
            let here: Vec<(String, ResolvedStart, bool)> = candidates
                .into_iter()
                .filter_map(|(agent, starting, stale_quota)| {
                    let resolved = resolve_agent_live(&agent, &starting).resolved?;
                    Some((agent.id, resolved, stale_quota))
                })
                .collect();
            let mut tasks = tokio::task::JoinSet::new();
            for (id, resolved, ask_quota) in here {
                tasks.spawn(async move {
                    let prefer_global = effective_prefer_global_cli(&id, &resolved);
                    let cli_override = resolved.cli_override.as_deref();
                    let server = &resolved.command;
                    let mut account = account::ask(&id, server, prefer_global, cli_override).await;
                    let signed_out = account.as_ref().is_some_and(|acc| acc.signed_in == Some(false));
                    let outcome = if ask_quota && !signed_out {
                        let outcome = quota::ask(&id, server, prefer_global, cli_override).await;
                        match &outcome {
                            quota::QuotaOutcome::Available(_) => {
                                if account.is_none() {
                                    account = Some(Account { signed_in: Some(true), who: String::new() });
                                }
                            }
                            quota::QuotaOutcome::SignedOut => {
                                if account.is_none() {
                                    account = Some(Account { signed_in: Some(false), who: String::new() });
                                }
                            }
                            quota::QuotaOutcome::Unsupported | quota::QuotaOutcome::Unavailable => {}
                        }
                        Some(outcome)
                    } else if signed_out {
                        Some(quota::QuotaOutcome::SignedOut)
                    } else {
                        None
                    };
                    (id, account, outcome)
                });
            }
            let mut said = Vec::new();
            let mut quotas = Vec::new();
            while let Some(Ok((id, account, outcome))) = tasks.join_next().await {
                said.push((id.clone(), account));
                if let Some(outcome) = outcome {
                    quotas.push((id, outcome));
                }
            }
            let mut now = agents.now();
            for (id, account) in said {
                if let Some(account) = account {
                    now.accounts.insert(id, account);
                }
            }
            let checked_at = Instant::now();
            for (id, outcome) in quotas {
                now.quota_checked.insert(id.clone(), checked_at);
                match outcome {
                    quota::QuotaOutcome::Available(quota) => {
                        now.quota_unsupported.remove(&id);
                        now.quotas.insert(id, quota);
                    }
                    quota::QuotaOutcome::SignedOut => {
                        now.quota_unsupported.remove(&id);
                        now.quotas.remove(&id);
                    }
                    quota::QuotaOutcome::Unsupported => {
                        now.quota_unsupported.insert(id.clone());
                        now.quotas.remove(&id);
                    }
                    quota::QuotaOutcome::Unavailable => {}
                }
            }
            now.checked_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| since.as_millis() as u64);
            drop(now);
            news();
        });
    }

    /// Refreshes one agent's quota in the background (debounced to at most once per minute),
    /// calling `news` when a new snapshot arrives.
    pub(crate) fn refresh_quota(self: &Arc<Self>, id: &str, news: impl FnOnce() + Send + 'static) {
        let Some((agent, starting)) = ({
            let now = self.now();
            let Some(agent) = self.known.iter().find(|agent| agent.id == id) else { return };
            if now.quota_checked.get(&agent.id).is_some_and(|at| at.elapsed() < QUOTA_TURN_DEBOUNCE) {
                return;
            }
            Some((agent.clone(), now.starting(&agent.id)))
        }) else {
            return;
        };
        let Some(resolved) = resolve_agent_live(&agent, &starting).resolved else {
            return;
        };
        self.now().quota_checked.insert(agent.id.clone(), Instant::now());
        let id = agent.id;
        let agents = self.clone();
        tokio::spawn(async move {
            let prefer_global = effective_prefer_global_cli(&id, &resolved);
            match quota::ask(&id, &resolved.command, prefer_global, resolved.cli_override.as_deref()).await {
                quota::QuotaOutcome::Available(snapshot) => {
                    let mut now = agents.now();
                    if now.accounts.get(&id).is_none_or(|acc| acc.signed_in != Some(true)) {
                        now.accounts.insert(id.clone(), Account { signed_in: Some(true), who: String::new() });
                    }
                    now.quota_unsupported.remove(&id);
                    now.quotas.insert(id, snapshot);
                    drop(now);
                    news();
                }
                quota::QuotaOutcome::SignedOut => {
                    let mut now = agents.now();
                    now.accounts.insert(id.clone(), Account { signed_in: Some(false), who: String::new() });
                    now.quota_unsupported.remove(&id);
                    now.quotas.remove(&id);
                    drop(now);
                    news();
                }
                quota::QuotaOutcome::Unsupported => {
                    let mut now = agents.now();
                    let changed = now.quota_unsupported.insert(id.clone()) | now.quotas.remove(&id).is_some();
                    drop(now);
                    if changed {
                        news();
                    }
                }
                quota::QuotaOutcome::Unavailable => {}
            }
        });
    }

    /// Records that agent `id` just reported exhausted quota (with optional `until_ms` reset time)
    /// so the UI immediately reflects spent status even before the next poll.
    pub(crate) fn mark_spent(&self, id: &str, model: Option<&str>, until_ms: u64) -> bool {
        if !self.knows(id) {
            return false;
        }
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_millis() as u64);
        let mut now = self.now();
        let updated = quota::spent_snapshot(now.quotas.get(id), model, until_ms, now_ms);
        now.quotas.insert(id.to_owned(), updated);
        true
    }

    /// Returns the latest cached quota snapshot for agent `id`, if one is known.
    pub(crate) fn cached_quota(&self, id: &str) -> Option<AgentQuota> {
        self.now().quotas.get(id).cloned()
    }

    /// Performs a live, non-LLM quota check for agent `id` when live quota polling is supported,
    /// updating cached account/quota state and returning `(outcome, state_changed)`.
    /// Returns `None` when `id` is unknown, not installed/resolved, or does not support live quota.
    pub(crate) async fn check_quota(&self, id: &str) -> Option<(quota::QuotaOutcome, bool)> {
        if !quota::supports(id) {
            return None;
        }
        let (agent, starting) = {
            let now = self.now();
            let agent = self.known.iter().find(|agent| agent.id == id)?.clone();
            (agent, now.starting(id))
        };
        let resolved = resolve_agent_live(&agent, &starting).resolved?;
        let prefer_global = effective_prefer_global_cli(id, &resolved);
        let outcome = quota::ask(id, &resolved.command, prefer_global, resolved.cli_override.as_deref()).await;
        let checked_at = Instant::now();
        let mut now = self.now();
        now.quota_checked.insert(id.to_owned(), checked_at);
        let changed = match &outcome {
            quota::QuotaOutcome::Available(snapshot) => {
                let mut dirty = false;
                if now.accounts.get(id).is_none_or(|acc| acc.signed_in != Some(true)) {
                    now.accounts.insert(id.to_owned(), Account { signed_in: Some(true), who: String::new() });
                    dirty = true;
                }
                dirty |= now.quota_unsupported.remove(id);
                dirty |= now.quotas.insert(id.to_owned(), snapshot.clone()).as_ref() != Some(snapshot);
                dirty
            }
            quota::QuotaOutcome::SignedOut => {
                let prev_signed_out = now.accounts.get(id).is_some_and(|acc| acc.signed_in == Some(false));
                now.accounts.insert(id.to_owned(), Account { signed_in: Some(false), who: String::new() });
                let mut dirty = !prev_signed_out;
                dirty |= now.quota_unsupported.remove(id);
                dirty |= now.quotas.remove(id).is_some();
                dirty
            }
            quota::QuotaOutcome::Unsupported => {
                now.quota_unsupported.insert(id.to_owned()) | now.quotas.remove(id).is_some()
            }
            quota::QuotaOutcome::Unavailable => false,
        };
        Some((outcome, changed))
    }

    pub(crate) fn updating(&self) -> bool {
        self.now().updating
    }

    pub(crate) fn look(self: &Arc<Self>, news: impl FnOnce() + Send + 'static) {
        {
            let mut now = self.now();
            if now.looked.is_some_and(|looked| looked.elapsed() < FRESH) {
                return;
            }
            now.looked = Some(Instant::now());
        }
        let agents = self.clone();
        tokio::spawn(async move {
            let before = agents.offers();
            agents.read_offers().await;
            if agents.offers() != before {
                news();
            }
        });
    }

    /// Installs agent `id`, telling `told` as it goes and `done` once it is over.
    pub(crate) fn install(
        self: &Arc<Self>,
        id: &str,
        told: impl Fn() + Send + Sync + 'static,
        done: impl FnOnce() + Send + 'static,
    ) -> Result<()> {
        let Some(agent) = self.known.iter().find(|agent| agent.id == id) else {
            bail!("This host does not know an agent called {id}.")
        };
        let Some(listing) = agent.listed.clone() else { bail!("{} is not one this host installs.", agent.name) };
        let (id, name) = (agent.id.clone(), agent.name.clone());
        if !self.begin(&id) {
            return Ok(());
        }
        let agents = self.clone();
        tokio::spawn(async move {
            match Lists::default().offered(&listing).await {
                Ok(Some(offered)) => agents.put_in(&id, &name, offered, &told).await,
                Ok(None) => agents.end(&id, Err(anyhow!("The list of agents to install no longer has {name}"))),
                Err(why) => agents.end(&id, Err(why)),
            }
            done();
        });
        Ok(())
    }

    /// Updates each agent Icebow installed that is behind what is offered, telling `told` as it
    /// goes and once it is over.
    pub(crate) fn update(self: &Arc<Self>, told: impl Fn() + Send + Sync + 'static) {
        if std::mem::replace(&mut self.now().updating, true) {
            return;
        }
        let agents = self.clone();
        tokio::spawn(async move {
            agents.read_offers().await;
            for agent in agents.known.iter().filter(|agent| agent.listed.is_some()) {
                let behind = {
                    let now = agents.now();
                    let (installed, offered) = (now.installed.get(&agent.id), now.offered.get(&agent.id));
                    installed
                        .zip(offered)
                        .filter(|(installed, offered)| newer(&offered.version, &installed.version))
                        .map(|(_, offered)| offered.clone())
                };
                if let Some(offered) = behind.filter(|_| agents.begin(&agent.id)) {
                    told();
                    agents.put_in(&agent.id, &agent.name, offered, &told).await;
                }
                agents.fit_pin(&agent.id, &told).await;
            }
            agents.now().updating = false;
            told();
        });
    }

    pub(crate) fn keep_up_to_date(self: &Arc<Self>, news: impl Fn() + Clone + Send + Sync + 'static) {
        if self.known.iter().all(|agent| agent.listed.is_none()) {
            return;
        }
        let agents = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep(SETTLING).await;
            loop {
                let Some(agents) = agents.upgrade() else { return };
                agents.update(news.clone());
                drop(agents);
                tokio::time::sleep(EVERY).await;
            }
        });
    }

    /// Gets the release the person chose for Icebow's copy of `id` to run, or forgets the one kept
    /// once they chose none, telling `told` as it goes; `changed` follows once what the copy runs
    /// did.
    pub(crate) fn pin(
        self: &Arc<Self>,
        id: &str,
        told: impl Fn() + Send + Sync + 'static,
        changed: impl FnOnce() + Send + 'static,
    ) {
        let (agents, id) = (self.clone(), id.to_owned());
        tokio::spawn(async move {
            if agents.fit_pin(&id, &told).await {
                changed();
            }
            told();
        });
    }

    /// Makes the release kept for Icebow's copy of `id` the one the person chose, again while they
    /// chose another as it came, and says whether what the copy runs changed.
    async fn fit_pin(&self, id: &str, told: &(dyn Fn() + Sync)) -> bool {
        if !pins_release(id) || !self.now().pinning.insert(id.to_owned()) {
            return false;
        }
        let folder = pin_folder(&self.folder, id);
        let mut changed = false;
        loop {
            let (asked, kept) = {
                let mut now = self.now();
                now.pin_trouble.remove(id);
                (now.prefs.pins.get(id).cloned(), now.pins.get(id).cloned())
            };
            let Some(asked) = asked else {
                if self.now().pins.remove(id).is_some() {
                    let _ = tokio::fs::remove_dir_all(&folder).await;
                    changed = true;
                }
                break;
            };
            if kept.as_ref().is_some_and(|kept| kept.version == asked) {
                break;
            }
            told();
            let got = match claude_code(&asked).await {
                Ok(offered) => match kept.filter(|kept| kept.version == offered.version) {
                    Some(kept) => Ok(kept),
                    None => offered.install(&folder, CLAUDE_CODE, "Claude Code", &|_| {}).await,
                },
                Err(why) => Err(why),
            };
            let mut now = self.now();
            match got {
                Ok(got) => changed |= now.pins.insert(id.to_owned(), got.clone()) != Some(got),
                Err(why) => {
                    let why = format!("{why:#}");
                    now.pin_trouble.insert(id.to_owned(), if why.ends_with('.') { why } else { format!("{why}.") });
                }
            }
            if now.prefs.pins.get(id) == Some(&asked) {
                break;
            }
        }
        self.now().pinning.remove(id);
        changed
    }

    async fn read_offers(&self) {
        let mut lists = Lists::default();
        for agent in &self.known {
            let Some(listing) = &agent.listed else { continue };
            if let Ok(Some(offered)) = lists.offered(listing).await {
                self.now().offered.insert(agent.id.clone(), offered);
            }
        }
        self.now().looked = Some(Instant::now());
    }

    fn begin(&self, id: &str) -> bool {
        let mut now = self.now();
        now.trouble.remove(id);
        now.installing.insert(id.to_owned())
    }

    /// Installs what is offered of agent `id`, telling `told` as more of its download arrives.
    async fn put_in(&self, id: &str, name: &str, offered: Offered, told: &(dyn Fn() + Sync)) {
        let had = {
            let mut now = self.now();
            now.offered.insert(id.to_owned(), offered.clone());
            now.installed.get(id).cloned()
        };
        let arrived = |fetched: Fetched| {
            if self.now().fetched.insert(id.to_owned(), fetched) != Some(fetched) {
                told();
            }
        };
        let installed = match had.filter(|had| !newer(&offered.version, &had.version)) {
            Some(had) => Ok(had),
            None => offered.install(&self.folder.join(id), id, name, &arrived).await,
        };
        self.end(id, installed);
    }

    fn end(&self, id: &str, installed: Result<Installed>) {
        let mut now = self.now();
        now.installing.remove(id);
        now.fetched.remove(id);
        match installed {
            Ok(installed) => {
                now.installed.insert(id.to_owned(), installed);
            }
            Err(why) => {
                let why = format!("{why:#}");
                now.trouble.insert(id.to_owned(), if why.ends_with('.') { why } else { format!("{why}.") });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_reads_as_a_line_or_as_a_list() {
        assert_eq!(command_line(" node  adapter.js "), Some(vec!["node".into(), "adapter.js".into()]));
        let listed = r#"["/Applications/My Agent/agent", "--acp"]"#;
        assert_eq!(command_line(listed), Some(vec!["/Applications/My Agent/agent".into(), "--acp".into()]));
        assert_eq!(command_line("  "), None);
        assert_eq!(command_line("[]"), None);
    }

    #[test]
    fn a_command_line_is_known_by_the_id_it_names_as_a_word_of_its_own() {
        let agents = Agents::open(&std::env::temp_dir().join("icebow-known-called"), KnownAgent::known());
        let called = |line: &str| agents.called(line);
        assert_eq!(called("agy acp").as_deref(), Some("agy"));
        assert_eq!(called("/Users/me/.local/bin/agy acp").as_deref(), Some("agy"));
        assert_eq!(called("/opt/homebrew/bin/agy acp --add-dir /code/api").as_deref(), Some("agy"));
        assert_eq!(called("npx @agentclientprotocol/codex-acp@2.12.1").as_deref(), Some("Codex"));
        assert_eq!(called("/opt/claude-agent-acp/claude-agent-acp").as_deref(), Some("Claude Code"));
        assert_eq!(called("droid exec --output-format acp-daemon").as_deref(), Some("Factory Droid"));
        assert_eq!(called("/usr/local/bin/amp-acp").as_deref(), Some("Amp"));
        assert_eq!(called("traecli acp serve").as_deref(), Some("Trae"));
        assert_eq!(called("omp acp").as_deref(), Some("OMP"));
        assert_eq!(called("npx @xai-official/grok agent stdio").as_deref(), Some("Grok Build"));
        assert_eq!(called("/Users/agyeman/bin/quill-acp"), None);
        assert_eq!(called("legacy-acp"), None);
    }

    #[test]
    fn resolve_agent_prefers_global_by_default_and_honors_source_and_custom_path() {
        let dir = std::env::temp_dir().join(format!("icebow-resolve-agent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let custom_bin = dir.join("custom-agy");
        std::fs::write(&custom_bin, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&custom_bin).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&custom_bin, perms).unwrap();
        }
        let agent = KnownAgent {
            id: "agy".into(),
            name: "agy".into(),
            command: vec!["/usr/local/bin/agy".into(), "acp".into()],
            found: true,
            listed: None,
        };
        let managed = Installed {
            version: "1.5.22".into(),
            command: vec!["/home/user/.icebow/agents/agy/1.5.22/agy".into(), "acp".into()],
            env: BTreeMap::from([("AGY_MANAGED".into(), "1".into())]),
        };

        let resolve = |installed: Option<&Installed>, prefs: &AgentPrefs| {
            resolve_agent_with(&agent, installed, prefs, None, |_| false, |_, _| None)
        };

        // Default: prefer_global = true -> picks global over managed.
        let prefs = AgentPrefs::default();
        let res = resolve(Some(&managed), &prefs);
        assert!(res.global_found);
        let resolved = res.resolved.unwrap();
        assert_eq!(resolved.active_source, AgentSource::Global);
        assert_eq!(resolved.active_path, "/usr/local/bin/agy");
        assert!(resolved.prefer_global_cli);

        // prefer_global = false -> picks managed over global.
        let mut prefs_managed = AgentPrefs { prefer_global: false, ..AgentPrefs::default() };
        let resolved = resolve(Some(&managed), &prefs_managed).resolved.unwrap();
        assert_eq!(resolved.active_source, AgentSource::Managed);
        assert_eq!(resolved.active_path, "/home/user/.icebow/agents/agy/1.5.22/agy");
        assert!(!resolved.prefer_global_cli);

        // Per-agent Global override wins even when host prefers managed.
        prefs_managed.sources.insert("agy".into(), AgentSource::Global);
        assert_eq!(resolve(Some(&managed), &prefs_managed).resolved.unwrap().active_source, AgentSource::Global);

        // Per-agent Managed override wins even when host prefers global.
        let mut per_managed = AgentPrefs::default();
        per_managed.sources.insert("agy".into(), AgentSource::Managed);
        assert_eq!(resolve(Some(&managed), &per_managed).resolved.unwrap().active_source, AgentSource::Managed);

        // Per-agent Custom path appends default `acp` arg when bare binary path is given.
        let mut per_custom = AgentPrefs::default();
        per_custom.sources.insert("agy".into(), AgentSource::Custom);
        per_custom.custom_paths.insert("agy".into(), custom_bin.to_string_lossy().into_owned());
        let resolved = resolve(Some(&managed), &per_custom).resolved.unwrap();
        assert_eq!(resolved.active_source, AgentSource::Custom);
        assert_eq!(resolved.command, vec![custom_bin.to_string_lossy().into_owned(), "acp".into()]);

        // Missing custom path does not silently fall back.
        per_custom.custom_paths.insert("agy".into(), "/nonexistent/custom-agy".into());
        assert!(resolve(Some(&managed), &per_custom).resolved.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pinned_claude_code_runs_in_icebows_copy_and_never_in_place_of_the_persons_own() {
        let claude = KnownAgent {
            id: "claude-agent-acp".into(),
            name: "Claude Code".into(),
            command: vec!["/nowhere/claude-agent-acp".into()],
            found: false,
            listed: Some(Listing::Registry { registry: ACP_REGISTRY.into(), id: "claude-acp".into() }),
        };
        let managed = Installed {
            version: "0.119.0".into(),
            command: vec!["/home/user/.icebow/agents/claude-agent-acp/0.119.0/claude-agent-acp".into()],
            env: BTreeMap::new(),
        };
        let pinned = "/home/user/.icebow/agents/claude-agent-acp-pinned/0.3.354/claude";
        let resolve = |prefs: &AgentPrefs, global_cli: Option<&str>| {
            let res = resolve_agent_with(&claude, Some(&managed), prefs, global_cli, |_| false, |_, _| None);
            run_pinned(res, Some(pinned)).resolved.unwrap()
        };

        let copy = resolve(&AgentPrefs::default(), None);
        assert_eq!(copy.active_source, AgentSource::Managed);
        assert_eq!(copy.cli_override.as_deref(), Some(pinned));
        let mut env = copy.env.clone();
        apply_cli_override_env("claude-agent-acp", &copy, &mut env, None);
        assert_eq!(env.get(CLAUDE_CODE_EXECUTABLE_ENV).map(String::as_str), Some(pinned));

        let mut own = AgentPrefs::default();
        own.sources.insert("claude-agent-acp".into(), AgentSource::Global);
        let bridged = resolve(&own, Some("/usr/local/bin/claude"));
        assert_eq!(bridged.active_source, AgentSource::Global);
        assert_eq!(bridged.cli_override.as_deref(), Some("/usr/local/bin/claude"));

        let unpinned =
            resolve_agent_with(&claude, Some(&managed), &AgentPrefs::default(), None, |_| false, |_, _| None);
        assert_eq!(run_pinned(unpinned, None).resolved.unwrap().cli_override, None);
    }

    #[test]
    fn codex_and_claude_global_and_custom_clis_bridge_through_managed_adapter_or_flag_needs_adapter() {
        let dir = std::env::temp_dir().join(format!("icebow-bridge-cli-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let custom_codex = dir.join("codex");
        std::fs::write(&custom_codex, "#!/bin/sh\necho 'codex-cli 0.177.1'\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&custom_codex).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&custom_codex, perms).unwrap();
        }
        let custom_codex_str = custom_codex.to_string_lossy().into_owned();

        let codex_agent = KnownAgent {
            id: "codex-acp".into(),
            name: "Codex".into(),
            command: vec!["/nowhere/codex-acp".into()],
            found: false,
            listed: Some(Listing::Registry { registry: ACP_REGISTRY.into(), id: "codex-acp".into() }),
        };
        let managed = Installed {
            version: "2.14.0".into(),
            command: vec!["/home/user/.icebow/agents/codex-acp/2.14.0/bin/codex-acp".into()],
            env: BTreeMap::new(),
        };

        // Global `codex` found on PATH, but neither global nor managed `codex-acp` installed yet:
        // both Auto and Global recognize `/opt/homebrew/bin/codex` and report `needs_adapter`.
        let mut prefs_global = AgentPrefs::default();
        prefs_global.sources.insert("codex-acp".into(), AgentSource::Global);
        for prefs in [AgentPrefs::default(), prefs_global.clone()] {
            let res =
                resolve_agent_with(&codex_agent, None, &prefs, Some("/opt/homebrew/bin/codex"), |_| false, |_, _| None);
            assert!(res.global_found);
            assert_eq!(res.global_path, "/opt/homebrew/bin/codex");
            assert!(res.needs_adapter);
            assert!(res.resolved.is_none());
        }

        // Once Icebow's managed `codex-acp` is installed, `Your own install` bridges `/opt/homebrew/bin/codex`
        // unconditionally via `CODEX_PATH` even if it is not strictly newer than bundled.
        let res = resolve_agent_with(
            &codex_agent,
            Some(&managed),
            &prefs_global,
            Some("/opt/homebrew/bin/codex"),
            |_| false,
            |_, _| None,
        );
        assert!(res.global_found);
        assert!(!res.needs_adapter);
        let resolved = res.resolved.unwrap();
        assert_eq!(resolved.active_source, AgentSource::Global);
        assert_eq!(resolved.active_path, "/opt/homebrew/bin/codex");
        assert_eq!(resolved.command, managed.command);
        assert_eq!(resolved.cli_override.as_deref(), Some("/opt/homebrew/bin/codex"));
        assert!(resolved.prefer_global_cli);
        let mut env = resolved.env.clone();
        apply_cli_override_env("codex-acp", &resolved, &mut env, None);
        assert_eq!(env.get("CODEX_PATH").map(String::as_str), Some("/opt/homebrew/bin/codex"));

        // In Automatic mode with prefer_global=true, a strictly newer global `codex` is bridged and
        // reported as Global; an older/equal one stays on Managed.
        let newer_auto = resolve_agent_with(
            &codex_agent,
            Some(&managed),
            &AgentPrefs::default(),
            Some("/opt/homebrew/bin/codex"),
            |_| false,
            |_, cli| Some(cli.to_string_lossy().into_owned()),
        );
        let resolved_auto = newer_auto.resolved.unwrap();
        assert_eq!(resolved_auto.active_source, AgentSource::Global);
        assert_eq!(resolved_auto.active_path, "/opt/homebrew/bin/codex");
        assert_eq!(resolved_auto.cli_override.as_deref(), Some("/opt/homebrew/bin/codex"));

        let older_auto = resolve_agent_with(
            &codex_agent,
            Some(&managed),
            &AgentPrefs::default(),
            Some("/opt/homebrew/bin/codex"),
            |_| false,
            |_, _| None,
        );
        let resolved_older = older_auto.resolved.unwrap();
        assert_eq!(resolved_older.active_source, AgentSource::Managed);
        assert_eq!(resolved_older.cli_override, None);

        // Explicit Managed source ignores global `codex` completely.
        let mut prefs_managed = AgentPrefs::default();
        prefs_managed.sources.insert("codex-acp".into(), AgentSource::Managed);
        let pinned = resolve_agent_with(
            &codex_agent,
            Some(&managed),
            &prefs_managed,
            Some("/opt/homebrew/bin/codex"),
            |_| false,
            |_, cli| Some(cli.to_string_lossy().into_owned()),
        );
        let pinned_resolved = pinned.resolved.unwrap();
        assert_eq!(pinned_resolved.active_source, AgentSource::Managed);
        assert_eq!(pinned_resolved.cli_override, None);

        // Custom path pointing to a `codex` CLI binary reports `needs_adapter` before `codex-acp`
        // is installed, and bridges through managed `codex-acp` once installed (overriding host env).
        let mut prefs_custom = AgentPrefs::default();
        prefs_custom.sources.insert("codex-acp".into(), AgentSource::Custom);
        prefs_custom.custom_paths.insert("codex-acp".into(), custom_codex_str.clone());
        let custom_missing_adapter =
            resolve_agent_with(&codex_agent, None, &prefs_custom, None, |p| p == custom_codex_str, |_, _| None);
        assert!(custom_missing_adapter.needs_adapter);
        assert!(custom_missing_adapter.resolved.is_none());

        let custom_bridged = resolve_agent_with(
            &codex_agent,
            Some(&managed),
            &prefs_custom,
            None,
            |p| p == custom_codex_str,
            |_, _| None,
        );
        assert!(!custom_bridged.needs_adapter);
        let custom_resolved = custom_bridged.resolved.unwrap();
        assert_eq!(custom_resolved.active_source, AgentSource::Custom);
        assert_eq!(custom_resolved.active_path, custom_codex_str);
        assert_eq!(custom_resolved.command, managed.command);
        let mut custom_env = BTreeMap::new();
        apply_cli_override_env(
            "codex-acp",
            &custom_resolved,
            &mut custom_env,
            Some(std::ffi::OsStr::new("/host/codex")),
        );
        assert_eq!(custom_env.get("CODEX_PATH").map(String::as_str), Some(custom_codex_str.as_str()));

        // Claude Code global CLI bridges via `CLAUDE_CODE_EXECUTABLE` when `Your own install` is chosen.
        let claude_agent = KnownAgent {
            id: "claude-agent-acp".into(),
            name: "Claude Code".into(),
            command: vec!["/nowhere/claude-agent-acp".into()],
            found: false,
            listed: Some(Listing::Registry { registry: ACP_REGISTRY.into(), id: "claude-acp".into() }),
        };
        let claude_managed = Installed {
            version: "0.114.0".into(),
            command: vec!["/home/user/.icebow/agents/claude-agent-acp/0.114.0/bin/claude-agent-acp".into()],
            env: BTreeMap::new(),
        };
        let mut claude_global = AgentPrefs::default();
        claude_global.sources.insert("claude-agent-acp".into(), AgentSource::Global);
        let claude_res = resolve_agent_with(
            &claude_agent,
            Some(&claude_managed),
            &claude_global,
            Some("/usr/local/bin/claude"),
            |_| false,
            |_, _| None,
        );
        let claude_resolved = claude_res.resolved.unwrap();
        assert_eq!(claude_resolved.active_source, AgentSource::Global);
        assert_eq!(claude_resolved.active_path, "/usr/local/bin/claude");
        let mut claude_env = BTreeMap::new();
        apply_cli_override_env("claude-agent-acp", &claude_resolved, &mut claude_env, None);
        assert_eq!(claude_env.get("CLAUDE_CODE_EXECUTABLE").map(String::as_str), Some("/usr/local/bin/claude"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn offers_mark_quota_support_and_clear_when_account_reports_unsupported() {
        let dir = std::env::temp_dir().join(format!("icebow-quota-support-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let agents = Agents::open(&dir, KnownAgent::known());
        let supported =
            |id: &str| agents.offers().into_iter().find(|offer| offer.id == id).expect("known agent").quota_supported;
        assert!(supported("claude-agent-acp"));
        assert!(supported("codex-acp"));
        assert!(supported("agy"));
        assert!(!supported("opencode"));
        assert!(!supported("grok"));
        assert!(!supported("copilot"));

        agents.now().quota_unsupported.insert("claude-agent-acp".to_owned());
        assert!(!supported("claude-agent-acp"));

        agents.clear_runtime_state(Some("claude-agent-acp"));
        assert!(supported("claude-agent-acp"));
    }

    #[test]
    fn codex_path_env_uses_newer_global_codex_unless_explicitly_managed_or_overridden() {
        let auto_managed_fallback = ResolvedStart {
            command: vec!["/home/user/.icebow/agents/codex-acp/2.14.0/bin/codex-acp".into()],
            env: BTreeMap::new(),
            configured_source: AgentSource::Auto,
            active_source: AgentSource::Managed,
            active_path: "/home/user/.icebow/agents/codex-acp/2.14.0/bin/codex-acp".into(),
            prefer_global_cli: false,
            cli_override: None,
        };

        // Automatic source injects newer global `codex` path even when `codex-acp` fell back to managed.
        let mut env = BTreeMap::new();
        apply_codex_path_env("codex-acp", &auto_managed_fallback, &mut env, None, |_| {
            Some("/opt/homebrew/bin/codex".into())
        });
        assert_eq!(env.get("CODEX_PATH").map(String::as_str), Some("/opt/homebrew/bin/codex"));

        // Explicit host CODEX_PATH is preserved (never clobbered).
        let mut env = BTreeMap::new();
        apply_codex_path_env(
            "codex-acp",
            &auto_managed_fallback,
            &mut env,
            Some(std::ffi::OsStr::new("/custom/codex")),
            |_| Some("/opt/homebrew/bin/codex".into()),
        );
        assert!(!env.contains_key("CODEX_PATH"));

        // Explicit registry/base env CODEX_PATH is preserved.
        let mut env = BTreeMap::from([("CODEX_PATH".into(), "/registry/codex".into())]);
        apply_codex_path_env("codex-acp", &auto_managed_fallback, &mut env, None, |_| {
            Some("/opt/homebrew/bin/codex".into())
        });
        assert_eq!(env.get("CODEX_PATH").map(String::as_str), Some("/registry/codex"));

        // Explicit per-agent Managed source pins Codex strictly to Icebow's bundled copy.
        let pinned_managed = ResolvedStart { configured_source: AgentSource::Managed, ..auto_managed_fallback.clone() };
        let mut env = BTreeMap::new();
        apply_codex_path_env("codex-acp", &pinned_managed, &mut env, None, |_| Some("/opt/homebrew/bin/codex".into()));
        assert!(!env.contains_key("CODEX_PATH"));

        // Non-Codex agents never receive CODEX_PATH.
        let mut env = BTreeMap::new();
        apply_codex_path_env("claude-agent-acp", &auto_managed_fallback, &mut env, None, |_| {
            Some("/opt/homebrew/bin/codex".into())
        });
        assert!(!env.contains_key("CODEX_PATH"));
    }
}
