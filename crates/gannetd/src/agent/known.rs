use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use anyhow::{Result, anyhow, bail};
use gannet_proto::{AgentOffer, AgentQuota, Fetched};

use super::{
    account::{self, Account},
    install::{ACP_REGISTRY, Installed, Listing, Lists, Offered, newer, on_path},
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
    /// Each agent Gannet knows: its id (also the folder its copies go in, and the name Gannet gives
    /// a program it gets alone), its name, the command that runs the person's own install, and
    /// where Gannet gets copies of it. Claude Code's and Codex's ACP servers are in the ACP
    /// registry. Antigravity's there is a server of its own, signed in apart from `agy` and only
    /// through ACP `authenticate`, which Gannet does not call, so Gannet's copy of Antigravity is
    /// `agy` itself, from Google's releases as its installer gets it, and shares the person's
    /// sign-in to `agy`, which is kept with the system's passwords.
    pub fn known() -> Vec<KnownAgent> {
        let registry = |id: &str| Listing::Registry { registry: ACP_REGISTRY.to_owned(), id: id.to_owned() };
        let agy = Listing::Releases {
            manifests: AGY_RELEASES.to_owned(),
            packed: "antigravity".to_owned(),
            args: vec!["acp".to_owned()],
        };
        let known = |id: &str, name: &str, command: &[&str], listed: Listing| KnownAgent {
            id: id.to_owned(),
            name: name.to_owned(),
            command: command.iter().map(|part| (*part).to_owned()).collect(),
            found: command.first().is_some_and(|program| on_path(program).is_some()),
            listed: Some(listed),
        };
        vec![
            known("claude-agent-acp", "Claude Code", &["claude-agent-acp"], registry("claude-acp")),
            known("codex-acp", "Codex", &["codex-acp"], registry("codex-acp")),
            known("agy", "Antigravity", &["agy", "acp"], agy),
            known("opencode", "OpenCode", &["opencode", "acp"], registry("opencode")),
            known("gemini", "Gemini CLI", &["gemini", "--acp"], registry("gemini")),
            known("copilot", "GitHub Copilot", &["copilot", "--acp"], registry("github-copilot")),
            known("pi", "Pi", &["pi", "--acp"], registry("pi")),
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
    quota_checked: HashMap<String, Instant>,
    checked: Option<Instant>,
    checked_ms: u64,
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

    fn started(&self, agent: &KnownAgent) -> Option<(String, Vec<String>)> {
        let copy = self.now().installed.get(&agent.id).map(|installed| installed.command.clone());
        let command = copy.or_else(|| agent.found.then(|| agent.command.clone()))?;
        Some((agent.name.clone(), command))
    }

    pub(crate) fn start(&self, id: &str) -> Option<(String, Vec<String>)> {
        self.started(self.known.iter().find(|agent| agent.id == id)?)
    }

    pub(crate) fn first_enabled(&self, disabled: &HashSet<String>) -> Option<(String, Vec<String>)> {
        self.known.iter().filter(|agent| !disabled.contains(&agent.id)).find_map(|agent| self.started(agent))
    }

    pub(crate) fn can_sign_out(&self, id: &str) -> bool {
        self.start(id).is_some_and(|(_, server)| account::logout_of(id, &server).is_some())
    }

    pub(crate) async fn sign_out(&self, id: &str) -> Result<String> {
        let Some((name, server)) = self.start(id) else {
            bail!("That agent is not installed on this computer.");
        };
        account::sign_out(id, &server).await?;
        let mut now = self.now();
        now.accounts.insert(id.to_owned(), Account { signed_in: Some(false), who: String::new() });
        now.quotas.remove(id);
        now.quota_checked.remove(id);
        Ok(name)
    }

    pub(crate) async fn use_reset_ticket(&self, id: &str, ticket_id: Option<&str>) -> Result<String> {
        let Some((name, server)) = self.start(id) else {
            bail!("That agent is not installed on this computer.");
        };
        let refreshed = quota::use_reset_ticket(id, &server, ticket_id).await?;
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
                bail!("Only Gannet\u{2019}s own copy of {name} can be uninstalled here.");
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
            let version = installed.map(|installed| installed.version.clone()).unwrap_or_default();
            let offered = now.offered.get(&agent.id);
            let latest = offered.filter(|offered| installed.is_none() || newer(&offered.version, &version));
            AgentOffer {
                id: agent.id.clone(),
                name: agent.name.clone(),
                found: agent.found || installed.is_some(),
                version,
                latest: latest.map(|offered| offered.version.clone()).unwrap_or_default(),
                installable: agent.listed.is_some(),
                installing: now.installing.contains(&agent.id),
                fetched: now.fetched.get(&agent.id).copied(),
                trouble: now.trouble.get(&agent.id).cloned().unwrap_or_default(),
                signed_in: now.accounts.get(&agent.id).and_then(|account| account.signed_in),
                account: now.accounts.get(&agent.id).map(|account| account.who.clone()).unwrap_or_default(),
                quota: now.quotas.get(&agent.id).cloned(),
                ..AgentOffer::default()
            }
        };
        self.known.iter().map(offer).collect()
    }

    /// Who the agent `id` says is signed in, asked now, for an agent here that says.
    pub(crate) async fn account(&self, id: &str) -> Option<Account> {
        let (_, server) = self.start(id)?;
        let account = account::ask(id, &server).await;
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
            let here: Vec<(String, Vec<String>, bool)> = {
                let now = agents.now();
                agents
                    .known
                    .iter()
                    .filter_map(|agent| {
                        let installed = now.installed.get(&agent.id);
                        let command = installed
                            .map(|i| i.command.clone())
                            .or_else(|| agent.found.then(|| agent.command.clone()))?;
                        let stale_quota =
                            again || now.quota_checked.get(&agent.id).is_none_or(|at| at.elapsed() >= QUOTA_FRESH);
                        Some((agent.id.clone(), command, stale_quota))
                    })
                    .collect()
            };
            let mut tasks = tokio::task::JoinSet::new();
            for (id, server, ask_quota) in here {
                tasks.spawn(async move {
                    let mut account = account::ask(&id, &server).await;
                    let mut signed_out = account.as_ref().is_some_and(|acc| acc.signed_in == Some(false));
                    let quota = if ask_quota && !signed_out {
                        match quota::ask(&id, &server).await {
                            quota::QuotaOutcome::Available(snapshot) => {
                                if account.is_none() {
                                    account = Some(Account { signed_in: Some(true), who: String::new() });
                                }
                                Some(Some(snapshot))
                            }
                            quota::QuotaOutcome::SignedOut => {
                                signed_out = true;
                                if account.is_none() {
                                    account = Some(Account { signed_in: Some(false), who: String::new() });
                                }
                                Some(None)
                            }
                            quota::QuotaOutcome::Unavailable => Some(None),
                        }
                    } else if signed_out {
                        Some(None)
                    } else {
                        None
                    };
                    (id, account, quota, signed_out)
                });
            }
            let mut said = Vec::new();
            let mut quotas = Vec::new();
            while let Some(Ok((id, account, quota, signed_out))) = tasks.join_next().await {
                said.push((id.clone(), account));
                if let Some(quota) = quota {
                    quotas.push((id, quota, signed_out));
                }
            }
            let mut now = agents.now();
            for (id, account) in said {
                if let Some(account) = account {
                    now.accounts.insert(id, account);
                }
            }
            let checked_at = Instant::now();
            for (id, quota, signed_out) in quotas {
                now.quota_checked.insert(id.clone(), checked_at);
                match quota {
                    Some(quota) => {
                        now.quotas.insert(id, quota);
                    }
                    None if signed_out => {
                        now.quotas.remove(&id);
                    }
                    None => {}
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
        let Some((id, server)) = ({
            let mut now = self.now();
            let agent = self.known.iter().find(|agent| agent.id == id);
            let Some(agent) = agent else { return };
            if now.quota_checked.get(&agent.id).is_some_and(|at| at.elapsed() < QUOTA_TURN_DEBOUNCE) {
                return;
            }
            let installed = now.installed.get(&agent.id);
            let command = installed.map(|i| i.command.clone()).or_else(|| agent.found.then(|| agent.command.clone()));
            let Some(command) = command else { return };
            now.quota_checked.insert(agent.id.clone(), Instant::now());
            Some((agent.id.clone(), command))
        }) else {
            return;
        };
        let agents = self.clone();
        tokio::spawn(async move {
            match quota::ask(&id, &server).await {
                quota::QuotaOutcome::Available(snapshot) => {
                    let mut now = agents.now();
                    if now.accounts.get(&id).is_none_or(|acc| acc.signed_in != Some(true)) {
                        now.accounts.insert(id.clone(), Account { signed_in: Some(true), who: String::new() });
                    }
                    now.quotas.insert(id, snapshot);
                    drop(now);
                    news();
                }
                quota::QuotaOutcome::SignedOut => {
                    let mut now = agents.now();
                    now.accounts.insert(id.clone(), Account { signed_in: Some(false), who: String::new() });
                    now.quotas.remove(&id);
                    drop(now);
                    news();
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

    /// Updates each agent Gannet installed that is behind what is offered, telling `told` as it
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
    fn the_agents_gannet_knows_include_claude_codex_antigravity_and_acp_registry_presets() {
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
                ("Pi", "pi --acp".to_owned()),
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
        assert_eq!(known[4].listed, registry("gemini"));
        assert_eq!(known[5].listed, registry("github-copilot"));
        assert_eq!(known[6].listed, registry("pi"));
    }

    #[test]
    fn a_command_line_is_known_by_the_id_it_names_as_a_word_of_its_own() {
        let agents = Agents::open(&std::env::temp_dir().join("gannet-known-called"), KnownAgent::known());
        let called = |line: &str| agents.called(line);
        assert_eq!(called("agy acp").as_deref(), Some("Antigravity"));
        assert_eq!(called("/Users/me/.local/bin/agy acp").as_deref(), Some("Antigravity"));
        assert_eq!(called("/opt/homebrew/bin/agy acp --add-dir /code/api").as_deref(), Some("Antigravity"));
        assert_eq!(called("npx @agentclientprotocol/codex-acp@2.12.1").as_deref(), Some("Codex"));
        assert_eq!(called("/opt/claude-agent-acp/claude-agent-acp").as_deref(), Some("Claude Code"));
        assert_eq!(called("/Users/agyeman/bin/quill-acp"), None);
        assert_eq!(called("legacy-acp"), None);
    }
}
