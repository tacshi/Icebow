use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use alton_proto::{AgentOffer, AgentQuota, AgentSource, Fetched};
use anyhow::{Result, anyhow, bail};

use super::{
    account::{self, Account},
    codex,
    install::{ACP_REGISTRY, Installed, Listing, Lists, Offered, is_executable, newer, on_path},
    quota,
};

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

impl KnownAgent {
    /// Each agent Alton knows: its id (also the folder its copies go in, and the name Alton gives
    /// a program it gets alone), its name, the command that runs the person's own install, and
    /// where Alton gets copies of it. Claude Code's and Codex's ACP servers are in the ACP
    /// registry. Antigravity's there is a server of its own, signed in apart from `agy` and only
    /// through ACP `authenticate`, which Alton does not call, so Alton's copy of Antigravity is
    /// `agy` itself, from Google's releases as its installer gets it, and shares the person's
    /// sign-in to `agy`, which is kept with the system's passwords.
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
            listed("agy", "Antigravity", &["agy", "acp"], agy),
            listed("opencode", "OpenCode", &["opencode", "acp"], registry("opencode")),
            local("gemini", "Gemini CLI", &["gemini", "--acp"]),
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

/// Host- and agent-level install source preferences controlling whether Alton runs globally
/// installed binaries on PATH, Alton's managed copies, or explicit custom paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentPrefs {
    pub prefer_global: bool,
    pub sources: HashMap<String, AgentSource>,
    pub custom_paths: HashMap<String, String>,
}

impl Default for AgentPrefs {
    fn default() -> Self {
        Self { prefer_global: true, sources: HashMap::new(), custom_paths: HashMap::new() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedStart {
    command: Vec<String>,
    env: BTreeMap<String, String>,
    configured_source: AgentSource,
    active_source: AgentSource,
    active_path: String,
    prefer_global_cli: bool,
}

fn is_bare_program(program: &str) -> bool {
    Path::new(program).components().count() == 1 && !program.contains(['/', '\\'])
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
fn resolve_custom(agent: &KnownAgent, raw: &str) -> Option<(String, Vec<String>)> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let direct = Path::new(raw);
    if is_executable(direct) {
        let mut command = Vec::with_capacity(agent.command.len().max(1));
        command.push(raw.to_owned());
        command.extend(agent.command.get(1..).unwrap_or_default().iter().cloned());
        return Some((raw.to_owned(), command));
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
    Some((resolved, command))
}

fn resolve_agent(
    agent: &KnownAgent,
    installed: Option<&Installed>,
    prefs: &AgentPrefs,
) -> (Option<(String, Vec<String>)>, Option<ResolvedStart>) {
    let global = resolve_global(agent);
    let managed = installed.map(|i| (i.command.first().cloned().unwrap_or_default(), i.command.clone(), i.env.clone()));
    let configured = prefs.sources.get(&agent.id).copied().unwrap_or(AgentSource::Auto);
    let make = |active_source: AgentSource,
                (active_path, command, env): (String, Vec<String>, BTreeMap<String, String>)| {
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
        }
    };
    let with_empty = |(path, command): (String, Vec<String>)| (path, command, BTreeMap::new());
    let resolved = match configured {
        AgentSource::Auto => {
            if prefs.prefer_global {
                global
                    .clone()
                    .map(|g| make(AgentSource::Global, with_empty(g)))
                    .or_else(|| managed.map(|m| make(AgentSource::Managed, m)))
            } else {
                managed
                    .map(|m| make(AgentSource::Managed, m))
                    .or_else(|| global.clone().map(|g| make(AgentSource::Global, with_empty(g))))
            }
        }
        AgentSource::Global => global.clone().map(|g| make(AgentSource::Global, with_empty(g))),
        AgentSource::Managed => managed.map(|m| make(AgentSource::Managed, m)),
        AgentSource::Custom => {
            let raw = prefs.custom_paths.get(&agent.id).map(String::as_str).unwrap_or_default();
            resolve_custom(agent, raw).map(|c| make(AgentSource::Custom, with_empty(c)))
        }
    };
    (global, resolved)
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
}

impl Agents {
    pub(crate) fn open(home: &Path, known: Vec<KnownAgent>) -> Arc<Agents> {
        let folder = home.join("agents");
        let installed = known
            .iter()
            .filter(|agent| agent.listed.is_some())
            .filter_map(|agent| Some((agent.id.clone(), Installed::kept(&folder.join(&agent.id))?)))
            .collect();
        let now = Mutex::new(Standing { installed, ..Standing::default() });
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
    }

    pub(crate) fn name_of(&self, id: &str) -> Option<String> {
        self.known.iter().find(|agent| agent.id == id).map(|agent| agent.name.clone())
    }

    fn resolve(&self, agent: &KnownAgent) -> Option<ResolvedStart> {
        let now = self.now();
        let (_, resolved) = resolve_agent(agent, now.installed.get(&agent.id), &now.prefs);
        resolved
    }

    fn started(&self, agent: &KnownAgent) -> Option<(String, Vec<String>)> {
        let resolved = self.resolve(agent)?;
        Some((agent.name.clone(), resolved.command))
    }

    pub(crate) fn start(&self, id: &str) -> Option<(String, Vec<String>)> {
        self.started(self.known.iter().find(|agent| agent.id == id)?)
    }

    pub(crate) fn start_with_cli_pref(&self, id: &str) -> Option<(String, Vec<String>, bool)> {
        let agent = self.known.iter().find(|agent| agent.id == id)?;
        let resolved = self.resolve(agent)?;
        let prefer_global = effective_prefer_global_cli(id, &resolved);
        Some((agent.name.clone(), resolved.command, prefer_global))
    }

    pub(crate) fn first_enabled(&self, disabled: &HashSet<String>) -> Option<(String, Vec<String>)> {
        self.known.iter().filter(|agent| !disabled.contains(&agent.id)).find_map(|agent| self.started(agent))
    }

    pub(crate) fn first_enabled_id(&self, disabled: &HashSet<String>) -> Option<String> {
        self.known
            .iter()
            .filter(|agent| !disabled.contains(&agent.id))
            .find(|agent| self.resolve(agent).is_some())
            .map(|agent| agent.id.clone())
    }

    pub(crate) fn env_of(&self, id: &str) -> BTreeMap<String, String> {
        let Some(resolved) =
            self.known.iter().find(|agent| agent.id == id).and_then(|agent| self.resolve(agent))
        else {
            return BTreeMap::new();
        };
        let mut env = resolved.env.clone();
        let host_codex_path = std::env::var_os(codex::CODEX_PATH_ENV);
        apply_codex_path_env(id, &resolved, &mut env, host_codex_path.as_deref(), codex::newer_global_codex);
        env
    }

    pub(crate) fn can_sign_out(&self, id: &str) -> bool {
        self.start_with_cli_pref(id)
            .is_some_and(|(_, server, prefer_global)| account::can_sign_out(id, &server, prefer_global))
    }

    pub(crate) async fn sign_out(&self, id: &str) -> Result<String> {
        let Some((name, server, prefer_global)) = self.start_with_cli_pref(id) else {
            bail!("That agent is not installed on this computer.");
        };
        account::sign_out(id, &server, prefer_global).await?;
        let mut now = self.now();
        now.accounts.insert(id.to_owned(), Account { signed_in: Some(false), who: String::new() });
        now.quotas.remove(id);
        now.quota_unsupported.remove(id);
        now.quota_checked.remove(id);
        Ok(name)
    }

    pub(crate) async fn use_reset_ticket(&self, id: &str, ticket_id: Option<&str>) -> Result<String> {
        let Some((name, server, prefer_global)) = self.start_with_cli_pref(id) else {
            bail!("That agent is not installed on this computer.");
        };
        let refreshed = quota::use_reset_ticket(id, &server, prefer_global, ticket_id).await?;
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
                bail!("Only Alton\u{2019}s own copy of {name} can be uninstalled here.");
            }
        }
        let dir = self.folder.join(id);
        if dir.exists() {
            tokio::fs::remove_dir_all(&dir).await?;
        }
        let mut now = self.now();
        now.installed.remove(id);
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
        let now = self.now();
        let offer = |agent: &KnownAgent| {
            let installed = now.installed.get(&agent.id);
            let (global, resolved) = resolve_agent(agent, installed, &now.prefs);
            let version = installed.map(|installed| installed.version.clone()).unwrap_or_default();
            let offered = now.offered.get(&agent.id);
            let latest = offered.filter(|offered| installed.is_none() || newer(&offered.version, &version));
            let source = now.prefs.sources.get(&agent.id).copied().unwrap_or(AgentSource::Auto);
            let custom_path = now.prefs.custom_paths.get(&agent.id).cloned().unwrap_or_default();
            let (found, active_source, active_path) = match resolved {
                Some(resolved) => (true, resolved.active_source, resolved.active_path),
                None => (false, AgentSource::Auto, String::new()),
            };
            let (global_found, global_path) = match global {
                Some((path, _)) => (true, path),
                None => (false, String::new()),
            };
            AgentOffer {
                id: agent.id.clone(),
                name: agent.name.clone(),
                found,
                version,
                latest: latest.map(|offered| offered.version.clone()).unwrap_or_default(),
                installable: agent.listed.is_some(),
                installing: now.installing.contains(&agent.id),
                fetched: now.fetched.get(&agent.id).copied(),
                trouble: now.trouble.get(&agent.id).cloned().unwrap_or_default(),
                signed_in: now.accounts.get(&agent.id).and_then(|account| account.signed_in),
                account: now.accounts.get(&agent.id).map(|account| account.who.clone()).unwrap_or_default(),
                quota: now.quotas.get(&agent.id).cloned(),
                quota_supported: quota::supports(&agent.id) && !now.quota_unsupported.contains(&agent.id),
                global_found,
                global_path,
                source,
                active_source,
                custom_path,
                active_path,
                ..AgentOffer::default()
            }
        };
        self.known.iter().map(offer).collect()
    }

    /// Who the agent `id` says is signed in, asked now, for an agent here that says.
    pub(crate) async fn account(&self, id: &str) -> Option<Account> {
        let (_, server, prefer_global) = self.start_with_cli_pref(id)?;
        let account = account::ask(id, &server, prefer_global).await;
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
            let here: Vec<(String, ResolvedStart, bool)> = {
                let now = agents.now();
                agents
                    .known
                    .iter()
                    .filter_map(|agent| {
                        let (_, resolved) = resolve_agent(agent, now.installed.get(&agent.id), &now.prefs);
                        let resolved = resolved?;
                        let stale_quota =
                            again || now.quota_checked.get(&agent.id).is_none_or(|at| at.elapsed() >= QUOTA_FRESH);
                        Some((agent.id.clone(), resolved, stale_quota))
                    })
                    .collect()
            };
            let mut tasks = tokio::task::JoinSet::new();
            for (id, resolved, ask_quota) in here {
                tasks.spawn(async move {
                    let prefer_global = effective_prefer_global_cli(&id, &resolved);
                    let server = resolved.command;
                    let mut account = account::ask(&id, &server, prefer_global).await;
                    let signed_out = account.as_ref().is_some_and(|acc| acc.signed_in == Some(false));
                    let outcome = if ask_quota && !signed_out {
                        let outcome = quota::ask(&id, &server, prefer_global).await;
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
        let Some((id, resolved)) = ({
            let mut now = self.now();
            let agent = self.known.iter().find(|agent| agent.id == id);
            let Some(agent) = agent else { return };
            if now.quota_checked.get(&agent.id).is_some_and(|at| at.elapsed() < QUOTA_TURN_DEBOUNCE) {
                return;
            }
            let (_, resolved) = resolve_agent(agent, now.installed.get(&agent.id), &now.prefs);
            let Some(resolved) = resolved else { return };
            now.quota_checked.insert(agent.id.clone(), Instant::now());
            Some((agent.id.clone(), resolved))
        }) else {
            return;
        };
        let agents = self.clone();
        tokio::spawn(async move {
            let prefer_global = effective_prefer_global_cli(&id, &resolved);
            match quota::ask(&id, &resolved.command, prefer_global).await {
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
    pub(crate) fn mark_spent(&self, id: &str, until_ms: u64) -> bool {
        if !self.knows(id) {
            return false;
        }
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_millis() as u64);
        let mut now = self.now();
        let updated = quota::spent_snapshot(now.quotas.get(id), until_ms, now_ms);
        now.quotas.insert(id.to_owned(), updated);
        true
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

    /// Updates each agent Alton installed that is behind what is offered, telling `told` as it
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
    fn the_agents_alton_knows_include_claude_codex_antigravity_and_acp_registry_presets() {
        let known = KnownAgent::known();
        let run: Vec<_> = known.iter().map(|agent| (agent.name.as_str(), agent.command.join(" "))).collect();
        assert_eq!(
            run,
            [
                ("Claude Code", "claude-agent-acp".to_owned()),
                ("Codex", "codex-acp".to_owned()),
                ("Antigravity", "agy acp".to_owned()),
                ("OpenCode", "opencode acp".to_owned()),
                ("Gemini CLI", "gemini --acp".to_owned()),
                ("GitHub Copilot", "copilot --acp".to_owned()),
                ("Pi", "pi-acp".to_owned()),
                ("Factory Droid", "droid exec --output-format acp-daemon".to_owned()),
                ("Amp", "amp-acp".to_owned()),
                ("Trae", "traecli acp serve".to_owned()),
                ("OMP", "omp acp".to_owned()),
            ]
        );
        let registry = |id: &str| Some(Listing::Registry { registry: ACP_REGISTRY.to_owned(), id: id.to_owned() });
        assert_eq!(known[0].listed, registry("claude-acp"));
        assert_eq!(known[1].listed, registry("codex-acp"));
        let Some(Listing::Releases { manifests, packed, args }) = &known[2].listed else { panic!("{:?}", known[2]) };
        assert!(manifests.starts_with("https://antigravity-cli-auto-updater-"), "{manifests}");
        assert_eq!(
            (packed.as_str(), &args[..]),
            ("antigravity", &known[2].command[1..]),
            "a copy runs as `agy acp` does"
        );
        assert_eq!(known[3].listed, registry("opencode"));
        assert_eq!(known[4].listed, None);
        assert_eq!(known[5].listed, registry("github-copilot-cli"));
        assert_eq!(known[6].listed, registry("pi-acp"));
        assert_eq!(known[7].listed, registry("factory-droid"));
        assert_eq!(known[8].listed, registry("amp-acp"));
        assert_eq!(known[9].listed, None);
        assert_eq!(known[10].listed, None);
    }

    #[test]
    fn a_command_line_is_known_by_the_id_it_names_as_a_word_of_its_own() {
        let agents = Agents::open(&std::env::temp_dir().join("alton-known-called"), KnownAgent::known());
        let called = |line: &str| agents.called(line);
        assert_eq!(called("agy acp").as_deref(), Some("Antigravity"));
        assert_eq!(called("/Users/me/.local/bin/agy acp").as_deref(), Some("Antigravity"));
        assert_eq!(called("/opt/homebrew/bin/agy acp --add-dir /code/api").as_deref(), Some("Antigravity"));
        assert_eq!(called("npx @agentclientprotocol/codex-acp@2.12.1").as_deref(), Some("Codex"));
        assert_eq!(called("/opt/claude-agent-acp/claude-agent-acp").as_deref(), Some("Claude Code"));
        assert_eq!(called("droid exec --output-format acp-daemon").as_deref(), Some("Factory Droid"));
        assert_eq!(called("/usr/local/bin/amp-acp").as_deref(), Some("Amp"));
        assert_eq!(called("traecli acp serve").as_deref(), Some("Trae"));
        assert_eq!(called("omp acp").as_deref(), Some("OMP"));
        assert_eq!(called("/Users/agyeman/bin/quill-acp"), None);
        assert_eq!(called("legacy-acp"), None);
    }

    #[test]
    fn resolve_agent_prefers_global_by_default_and_honors_source_and_custom_path() {
        let dir = std::env::temp_dir().join(format!("alton-resolve-agent-{}", std::process::id()));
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
            name: "Antigravity".into(),
            command: vec!["/usr/local/bin/agy".into(), "acp".into()],
            found: true,
            listed: None,
        };
        let managed = Installed {
            version: "1.5.22".into(),
            command: vec!["/home/user/.alton/agents/agy/1.5.22/agy".into(), "acp".into()],
            env: BTreeMap::from([("AGY_MANAGED".into(), "1".into())]),
        };

        // Default: prefer_global = true -> picks global over managed.
        let prefs = AgentPrefs::default();
        let (global, resolved) = resolve_agent(&agent, Some(&managed), &prefs);
        assert!(global.is_some());
        let resolved = resolved.unwrap();
        assert_eq!(resolved.active_source, AgentSource::Global);
        assert_eq!(resolved.active_path, "/usr/local/bin/agy");
        assert!(resolved.prefer_global_cli);

        // prefer_global = false -> picks managed over global.
        let mut prefs_managed = AgentPrefs { prefer_global: false, ..AgentPrefs::default() };
        let (_, resolved) = resolve_agent(&agent, Some(&managed), &prefs_managed);
        let resolved = resolved.unwrap();
        assert_eq!(resolved.active_source, AgentSource::Managed);
        assert_eq!(resolved.active_path, "/home/user/.alton/agents/agy/1.5.22/agy");
        assert!(!resolved.prefer_global_cli);

        // Per-agent Global override wins even when host prefers managed.
        prefs_managed.sources.insert("agy".into(), AgentSource::Global);
        let (_, resolved) = resolve_agent(&agent, Some(&managed), &prefs_managed);
        assert_eq!(resolved.unwrap().active_source, AgentSource::Global);

        // Per-agent Managed override wins even when host prefers global.
        let mut per_managed = AgentPrefs::default();
        per_managed.sources.insert("agy".into(), AgentSource::Managed);
        let (_, resolved) = resolve_agent(&agent, Some(&managed), &per_managed);
        assert_eq!(resolved.unwrap().active_source, AgentSource::Managed);

        // Per-agent Custom path appends default `acp` arg when bare binary path is given.
        let mut per_custom = AgentPrefs::default();
        per_custom.sources.insert("agy".into(), AgentSource::Custom);
        per_custom.custom_paths.insert("agy".into(), custom_bin.to_string_lossy().into_owned());
        let (_, resolved) = resolve_agent(&agent, Some(&managed), &per_custom);
        let resolved = resolved.unwrap();
        assert_eq!(resolved.active_source, AgentSource::Custom);
        assert_eq!(resolved.command, vec![custom_bin.to_string_lossy().into_owned(), "acp".into()]);

        // Missing custom path does not silently fall back.
        per_custom.custom_paths.insert("agy".into(), "/nonexistent/custom-agy".into());
        let (_, resolved) = resolve_agent(&agent, Some(&managed), &per_custom);
        assert!(resolved.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn offers_mark_quota_support_and_clear_when_account_reports_unsupported() {
        let dir = std::env::temp_dir().join(format!("alton-quota-support-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let agents = Agents::open(&dir, KnownAgent::known());
        let supported =
            |id: &str| agents.offers().into_iter().find(|offer| offer.id == id).expect("known agent").quota_supported;
        assert!(supported("claude-agent-acp"));
        assert!(supported("codex-acp"));
        assert!(supported("agy"));
        assert!(!supported("opencode"));
        assert!(!supported("gemini"));
        assert!(!supported("copilot"));

        agents.now().quota_unsupported.insert("claude-agent-acp".to_owned());
        assert!(!supported("claude-agent-acp"));

        agents.clear_runtime_state(Some("claude-agent-acp"));
        assert!(supported("claude-agent-acp"));
    }

    #[test]
    fn codex_path_env_uses_newer_global_codex_unless_explicitly_managed_or_overridden() {
        let auto_managed_fallback = ResolvedStart {
            command: vec!["/home/user/.alton/agents/codex-acp/2.14.0/bin/codex-acp".into()],
            env: BTreeMap::new(),
            configured_source: AgentSource::Auto,
            active_source: AgentSource::Managed,
            active_path: "/home/user/.alton/agents/codex-acp/2.14.0/bin/codex-acp".into(),
            prefer_global_cli: false,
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

        // Explicit per-agent Managed source pins Codex strictly to Alton's bundled copy.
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
