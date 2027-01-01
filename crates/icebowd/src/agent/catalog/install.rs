use std::{
    collections::{BTreeMap, HashMap},
    path::{Component, Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use tokio::process::Command;

use crate::machine::{
    disk::download::{Arrived, Checksum, Download, INSTALLING, curl_proto, in_place, run},
    program::{on_path, runs_musl},
};

pub(crate) const ACP_REGISTRY: &str = "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";

const READING: Duration = Duration::from_secs(30);
const RECEIPT: &str = "installed.json";

/// Where Icebow gets its own copies of an agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listing {
    /// The ACP registry at `registry`, which lists the agent's ACP server as `id`.
    Registry { registry: String, id: String },
    /// Its makers' own releases, as Google releases `agy`: under `manifests`, a manifest for each
    /// kind of computer names the latest version, where its program is, and the program's SHA-512.
    /// The program comes as it is, or in an archive that holds it as `packed`; Icebow's copy runs
    /// with `args`.
    Releases { manifests: String, packed: String, args: Vec<String> },
}

/// What the lists Icebow installs agents from offer, each read once.
#[derive(Default)]
pub(crate) struct Lists {
    registries: HashMap<String, Result<Registry, String>>,
}

impl Lists {
    /// What `listing` offers now, or `None` if it no longer lists the agent.
    pub(crate) async fn offered(&mut self, listing: &Listing) -> Result<Option<Offered>> {
        match listing {
            Listing::Registry { registry, id } => {
                if !self.registries.contains_key(registry) {
                    let read = Registry::read(registry).await.map_err(|why| format!("{why:#}"));
                    self.registries.insert(registry.clone(), read);
                }
                match &self.registries[registry] {
                    Ok(read) => Ok(read.offered(id)),
                    Err(why) => Err(anyhow!("{why}")),
                }
            }
            Listing::Releases { manifests, packed, args } => released(manifests, packed, args).await.map(Some),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Installed {
    pub version: String,
    pub command: Vec<String>,
    pub env: BTreeMap<String, String>,
}

impl Installed {
    pub(crate) fn kept(folder: &Path) -> Option<Installed> {
        let receipt: Value = serde_json::from_str(&std::fs::read_to_string(folder.join(RECEIPT)).ok()?).ok()?;
        let version = receipt["version"].as_str()?.to_owned();
        let command: Vec<String> = serde_json::from_value(receipt["command"].clone()).ok()?;
        let env: BTreeMap<String, String> = serde_json::from_value(receipt["env"].clone()).unwrap_or_default();
        let there = command.first().is_some_and(|program| Path::new(program).is_file());
        there.then_some(Installed { version, command, env })
    }
}

struct Registry {
    listed: Value,
    local: bool,
}

/// Reads the JSON at `address`, over https, or from a file as tests list agents.
async fn read_json(address: &str) -> Result<Value> {
    let proto = curl_proto(address, address.starts_with("file://"))?;
    let mut curl = Command::new("curl");
    crate::http::apply_curl_proxy(&mut curl);
    curl.args([
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--proto",
        proto,
        "--proto-redir",
        proto,
        "--max-time",
    ])
    .arg(READING.as_secs().to_string())
    .arg("--")
    .arg(address);
    let said = run(curl, READING, "curl").await?;
    Ok(serde_json::from_slice(&said)?)
}

impl Registry {
    async fn read(address: &str) -> Result<Registry> {
        let listed = read_json(address).await.context("Icebow could not read the list of agents to install")?;
        Ok(Registry { listed, local: address.starts_with("file://") })
    }

    fn offered(&self, id: &str) -> Option<Offered> {
        let agents = self.listed["agents"].as_array()?;
        let agent = agents.iter().find(|agent| agent["id"].as_str() == Some(id))?;
        let version = agent["version"].as_str()?.to_owned();
        let ways = &agent["distribution"];
        let args = |way: &Value| serde_json::from_value::<Vec<String>>(way["args"].clone()).unwrap_or_default();
        let env = |way: &Value| -> BTreeMap<String, String> {
            way["env"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                .collect()
        };
        let archive = this_computer().map(|target| &ways["binary"][target]).and_then(|built| {
            let checksum = Checksum::Sha256(built["sha256"].as_str()?.to_ascii_lowercase());
            Some(Get::Archive {
                download: Download { address: built["archive"].as_str()?.to_owned(), checksum, local: self.local },
                program: built["cmd"].as_str()?.to_owned(),
                args: args(built),
                env: env(built),
            })
        });
        let npm = || {
            let package = &ways["npx"];
            Some(Get::Npm { package: package["package"].as_str()?.to_owned(), args: args(package), env: env(package) })
        };
        Some(Offered { version, get: archive.or_else(npm) })
    }
}

/// What its makers release for this computer now, as their manifest for it under `manifests`
/// says: nothing to get where they build none.
async fn released(manifests: &str, packed: &str, args: &[String]) -> Result<Offered> {
    let Some(platform) = go_platform() else { return Ok(Offered { version: String::new(), get: None }) };
    let address = format!("{}/{platform}.json", manifests.trim_end_matches('/'));
    let manifest = read_json(&address).await.context("Icebow could not read which release is the latest")?;
    let said = |key: &str| manifest[key].as_str().filter(|said| !said.is_empty()).map(str::to_owned);
    let (Some(version), Some(address), Some(sha512)) = (said("version"), said("url"), said("sha512")) else {
        bail!("Icebow could not read which release is the latest.")
    };
    let checksum = Checksum::Sha512(sha512.to_ascii_lowercase());
    let download = Download { address, checksum, local: manifests.starts_with("file://") };
    Ok(Offered { version, get: Some(Get::Program { download, packed: packed.to_owned(), args: args.to_vec() }) })
}

/// Where npm keeps the packages Icebow reads releases of.
const NPM_REGISTRY: &str = "https://registry.npmjs.org";
/// The Claude Agent SDK, whose package for each kind of computer holds Claude Code's program.
const CLAUDE_AGENT_SDK: &str = "@anthropic-ai/claude-agent-sdk";
/// What Icebow calls Claude Code's program in the folder it keeps a release of it in.
pub(crate) const CLAUDE_CODE: &str = "claude";

/// A release of Claude Code the person may ask for: `latest`, or a version as npm writes one.
pub(crate) fn sdk_release(asked: &str) -> Option<String> {
    let asked = asked.trim();
    if asked.eq_ignore_ascii_case("latest") {
        return Some("latest".to_owned());
    }
    let asked = asked.trim_start_matches('v');
    let fits = asked.len() <= 64
        && asked.starts_with(|c: char| c.is_ascii_digit())
        && asked.chars().all(|c| c.is_ascii_alphanumeric() || ".-+".contains(c));
    fits.then(|| asked.to_owned())
}

/// Claude Code's program for this computer as the Claude Agent SDK `release` ships it, `latest`
/// being its newest.
pub(crate) async fn claude_code(release: &str) -> Result<Offered> {
    let Some(release) = sdk_release(release) else { bail!("{release} is not a version of the Claude Agent SDK.") };
    let Some(platform) = npm_platform() else { return Ok(Offered { version: release, get: None }) };
    let address = format!("{NPM_REGISTRY}/{CLAUDE_AGENT_SDK}-{platform}/{release}");
    let said = read_json(&address).await.with_context(|| format!("npm has no Claude Agent SDK {release}"))?;
    npm_program(&said, &format!("package/{CLAUDE_CODE}{}", std::env::consts::EXE_SUFFIX))
        .context("npm did not say where Claude Code's program is, or what it hashes to")
}

/// The program at `packed` in the npm package release `said` describes.
fn npm_program(said: &Value, packed: &str) -> Option<Offered> {
    use base64::Engine as _;
    let version = said["version"].as_str()?.to_owned();
    let address = said["dist"]["tarball"].as_str()?.to_owned();
    let sha512 = said["dist"]["integrity"].as_str()?.strip_prefix("sha512-")?;
    let sha512 = base64::engine::general_purpose::STANDARD.decode(sha512).ok()?;
    let checksum = Checksum::Sha512(sha512.iter().map(|byte| format!("{byte:02x}")).collect());
    let download = Download { address, checksum, local: false };
    Some(Offered { version, get: Some(Get::Program { download, packed: packed.to_owned(), args: Vec::new() }) })
}

/// This computer as npm packages built for each kind name it: `darwin-arm64`, `win32-x64`, and
/// `linux-x64-musl` on a Linux whose C library is musl.
fn npm_platform() -> Option<String> {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        "linux" => "linux",
        _ => return None,
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        _ => return None,
    };
    let musl = os == "linux" && runs_musl();
    Some(format!("{os}-{arch}{}", if musl { "-musl" } else { "" }))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Offered {
    pub version: String,
    get: Option<Get>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Get {
    /// An archive, kept as it unpacks, with the program at `program` inside it.
    Archive { download: Download, program: String, args: Vec<String>, env: BTreeMap<String, String> },
    /// The program alone: as it is, or taken out of an archive that holds it as `packed`.
    Program { download: Download, packed: String, args: Vec<String> },
    /// A package npm installs, with a program of the name Icebow gives it.
    Npm { package: String, args: Vec<String>, env: BTreeMap<String, String> },
}

impl Offered {
    /// Whether there is anything of it to install on this system.
    pub(crate) fn has_package(&self) -> bool {
        self.get.is_some()
    }

    /// Installs it in a folder of its version within `folder`, where a program Icebow names itself
    /// is called `program`, and says how it runs; `arrived` hears how much of its download has.
    pub(crate) async fn install(
        &self,
        folder: &Path,
        program: &str,
        called: &str,
        arrived: Arrived<'_>,
    ) -> Result<Installed> {
        let Some(get) = &self.get else { bail!("There is no {called} for this kind of computer to install.") };
        if self.version.is_empty()
            || self.version.starts_with('.')
            || !self.version.chars().all(|c| c.is_ascii_alphanumeric() || ".-+_".contains(c))
        {
            bail!("{called} is offered under a version Icebow cannot use.")
        }
        let partial = folder.join(format!(".{}.partial", self.version));
        let place = folder.join(&self.version);
        let _ = tokio::fs::remove_dir_all(&partial).await;
        tokio::fs::create_dir_all(&partial).await.context("Icebow could not make a folder for it")?;
        let fetched = match get {
            Get::Archive { download, program, args, env } => unpacked(download, program, &partial, called, arrived)
                .await
                .map(|program| (program, args.clone(), env.clone())),
            Get::Program { download, packed, args } => {
                let alone = alone(download, packed, program, &partial, called, arrived);
                alone.await.map(|program| (program, args.clone(), BTreeMap::new()))
            }
            Get::Npm { package, args, env } => npm_install(package, program, &partial, called)
                .await
                .map(|program| (program, args.clone(), env.clone())),
        };
        let (within, args, env) = match fetched {
            Ok(fetched) => fetched,
            Err(failed) => {
                let _ = tokio::fs::remove_dir_all(&partial).await;
                return Err(failed);
            }
        };
        let _ = tokio::fs::remove_dir_all(&place).await;
        tokio::fs::rename(&partial, &place).await.context("Icebow could not put it in place")?;
        let program = place.join(within).to_string_lossy().into_owned();
        let installed =
            Installed { version: self.version.clone(), command: std::iter::once(program).chain(args).collect(), env };
        let before = Installed::kept(folder).map(|before| before.version);
        keep_receipt(folder, &installed).await?;
        forget_all_but(folder, &[Some(self.version.as_str()), before.as_deref()]).await;
        Ok(installed)
    }
}

/// A version in the order of semantic versions: its numbers, then a release after all that came before it,
/// then those among themselves.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Version<'a> {
    numbers: Vec<u64>,
    released: bool,
    before: Vec<Part<'a>>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Part<'a> {
    Number(u64),
    Word(&'a str),
}

impl<'a> Version<'a> {
    fn read(version: &'a str) -> Self {
        let version = version.trim().trim_start_matches('v');
        let version = version.split_once('+').map_or(version, |(before_build, _)| before_build);
        let (release, before) = version.split_once('-').map_or((version, None), |(release, tag)| (release, Some(tag)));
        let part = |part: &'a str| part.parse().map_or(Part::Word(part), Part::Number);
        Self {
            numbers: release.split('.').map_while(|part| part.parse().ok()).collect(),
            released: before.is_none(),
            before: before.map_or_else(Vec::new, |before| before.split('.').map(part).collect()),
        }
    }
}

pub(crate) fn newer(a: &str, b: &str) -> bool {
    Version::read(a) > Version::read(b)
}

fn this_computer() -> Option<&'static str> {
    Some(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "darwin-aarch64",
        ("macos", "x86_64") => "darwin-x86_64",
        ("linux", "aarch64") => "linux-aarch64",
        ("linux", "x86_64") => "linux-x86_64",
        ("windows", "aarch64") => "windows-aarch64",
        ("windows", "x86_64") => "windows-x86_64",
        _ => return None,
    })
}

/// This computer as releases built with Go name it, as `agy`'s are: `darwin_arm64`,
/// `windows_amd64`, and `linux_amd64_musl` on a Linux whose C library is musl.
fn go_platform() -> Option<String> {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        os @ ("linux" | "windows") => os,
        _ => return None,
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "amd64",
        _ => return None,
    };
    let musl = os == "linux" && runs_musl();
    Some(format!("{os}_{arch}{}", if musl { "_musl" } else { "" }))
}

/// Downloads an archive into `into` and unpacks it there, its program at `program` inside it.
async fn unpacked(
    download: &Download,
    program: &str,
    into: &Path,
    called: &str,
    arrived: Arrived<'_>,
) -> Result<PathBuf> {
    let within =
        inside(program).with_context(|| format!("The list of agents to install names no program of {called}'s"))?;
    download.unpack_into(into, called, arrived).await?;
    in_place(into, &within, called)?;
    Ok(within)
}

/// `program` as a path that stays inside the folder it is joined to, or nothing.
fn inside(program: &str) -> Option<PathBuf> {
    let mut within = PathBuf::new();
    for part in Path::new(program).components() {
        match part {
            Component::CurDir => {}
            Component::Normal(part) => within.push(part),
            _ => return None,
        }
    }
    (within.components().count() > 0).then_some(within)
}

/// Downloads a program into `into`, named `program` there, out of the archive it comes in if it
/// comes in one.
async fn alone(
    download: &Download,
    packed: &str,
    program: &str,
    into: &Path,
    called: &str,
    arrived: Arrived<'_>,
) -> Result<PathBuf> {
    let within = PathBuf::from(format!("{program}{}", std::env::consts::EXE_SUFFIX));
    if download.packed() {
        let packed =
            inside(packed).with_context(|| format!("Icebow does not know which file is {called}'s program"))?;
        download.unpack_into(into, called, arrived).await?;
        if packed != within {
            let missing = || format!("{called} was downloaded, and its program was not in it.");
            tokio::fs::rename(into.join(packed), into.join(&within)).await.with_context(missing)?;
        }
    } else {
        download.fetch(&into.join(&within), called, arrived).await?;
    }
    in_place(into, &within, called)?;
    Ok(within)
}

async fn npm_install(package: &str, program: &str, into: &Path, called: &str) -> Result<PathBuf> {
    if package.is_empty() || package.starts_with('-') {
        bail!("The list of agents to install gives {called} a package name Icebow cannot use.")
    }
    let npm = if cfg!(windows) { "npm.cmd" } else { "npm" };
    let Some(npm) = on_path(npm) else {
        bail!("Installing {called} takes npm, which comes with Node.js. Install Node.js, then try again.")
    };
    let mut install = Command::new(npm);
    crate::http::apply_proxy_env(&mut install);
    install.args(["install", "--global", "--no-fund", "--no-audit", "--prefix"]).arg(into).arg("--").arg(package);
    run(install, INSTALLING, "npm").await.with_context(|| format!("npm could not install {called}"))?;
    let within = if cfg!(windows) { PathBuf::from(format!("{program}.cmd")) } else { Path::new("bin").join(program) };
    if !into.join(&within).exists() {
        bail!("npm installed {called}, and its program {program} was not there.")
    }
    Ok(within)
}

async fn keep_receipt(folder: &Path, installed: &Installed) -> Result<()> {
    let mut receipt = json!({ "version": installed.version, "command": installed.command });
    if !installed.env.is_empty() {
        receipt["env"] = json!(installed.env);
    }
    let writing = folder.join(format!(".{RECEIPT}"));
    tokio::fs::write(&writing, receipt.to_string()).await.context("Icebow could not note what it installed")?;
    tokio::fs::rename(&writing, folder.join(RECEIPT)).await.context("Icebow could not note what it installed")?;
    Ok(())
}

async fn forget_all_but(folder: &Path, kept: &[Option<&str>]) {
    let Ok(mut entries) = tokio::fs::read_dir(folder).await else { return };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let is_folder = entry.file_type().await.is_ok_and(|kind| kind.is_dir());
        let name = entry.file_name();
        if is_folder && !kept.iter().flatten().any(|kept| name == *kept) {
            let _ = tokio::fs::remove_dir_all(entry.path()).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_is_newer_by_its_numbers_and_a_release_than_what_came_before_it() {
        assert!(newer("0.114.0", "0.113.0"));
        assert!(newer("0.113.10", "0.113.9"));
        assert!(newer("2.0.0", "1.99.99"));
        assert!(newer("1.2.0", "1.2.0-beta.1"));
        assert!(!newer("1.2.0-beta.1", "1.2.0"));
        assert!(newer("1.2.0-beta.2", "1.2.0-beta.1"));
        assert!(!newer("1.2.0+2", "1.2.0+1"));
        let in_order = [
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.9",
            "1.0.0-rc.10",
            "1.0.0-rc.10.1",
            "1.0.0",
        ];
        for pair in in_order.windows(2) {
            assert!(newer(pair[1], pair[0]) && !newer(pair[0], pair[1]), "{pair:?}");
        }
        assert!(!newer("0.113.0", "0.113.0"));
        assert!(!newer("0.112.0", "0.113.0"));
        assert!(newer("v1.0.1", "1.0.0"));
    }

    #[test]
    fn a_program_in_an_archive_stays_inside_it() {
        assert_eq!(inside("./claude-agent-acp"), Some(PathBuf::from("claude-agent-acp")));
        assert_eq!(inside("bin/agent"), Some(Path::new("bin").join("agent")));
        assert_eq!(inside("../agent"), None);
        assert_eq!(inside("/usr/bin/agent"), None);
        assert_eq!(inside("."), None);
    }

    #[test]
    fn the_registry_offers_an_archive_for_this_computer_before_a_package() {
        let target = this_computer().expect("a computer the registry builds for");
        let registry = Registry {
            listed: json!({ "agents": [
            { "id": "both", "version": "1.0.0", "distribution": {
                "binary": { target: { "archive": "https://example.com/a.zip", "cmd": "./a", "sha256": "AB12", "env": { "A_MODE": "1" } } },
                "npx": { "package": "a@1.0.0" } } },
            { "id": "package", "version": "2.0.0", "distribution": { "npx": { "package": "b@2.0.0", "args": ["--acp"], "env": { "B_NO_UPDATE": "true" } } } },
            { "id": "unchecked", "version": "3.0.0", "distribution": {
                "binary": { target: { "archive": "https://example.com/c.zip", "cmd": "./c" } } } },
        ] }),
            local: false,
        };
        let both = registry.offered("both").unwrap();
        let download = Download {
            address: "https://example.com/a.zip".into(),
            checksum: Checksum::Sha256("ab12".into()),
            local: false,
        };
        let archive = Get::Archive {
            download,
            program: "./a".into(),
            args: vec![],
            env: BTreeMap::from([("A_MODE".into(), "1".into())]),
        };
        assert_eq!(both, Offered { version: "1.0.0".into(), get: Some(archive) });
        let package = registry.offered("package").unwrap();
        assert_eq!(
            package.get,
            Some(Get::Npm {
                package: "b@2.0.0".into(),
                args: vec!["--acp".into()],
                env: BTreeMap::from([("B_NO_UPDATE".into(), "true".into())]),
            })
        );
        assert_eq!(registry.offered("unchecked").unwrap().get, None);
        assert_eq!(registry.offered("absent"), None);
    }

    #[test]
    fn a_claude_agent_sdk_release_is_latest_or_a_version_npm_could_name() {
        assert_eq!(sdk_release(" Latest ").as_deref(), Some("latest"));
        assert_eq!(sdk_release("v0.3.354").as_deref(), Some("0.3.354"));
        assert_eq!(sdk_release("0.4.0-beta.1").as_deref(), Some("0.4.0-beta.1"));
        assert_eq!(sdk_release(""), None);
        assert_eq!(sdk_release("next"), None);
        assert_eq!(sdk_release("0.3.354/../../evil"), None);
        assert_eq!(sdk_release("0.3.354?x=1"), None);
    }

    #[test]
    fn an_npm_release_offers_its_tarball_checked_by_its_sha512() {
        let said = json!({ "version": "0.3.354", "dist": {
            "tarball": "https://registry.npmjs.org/sdk/-/sdk-0.3.354.tgz",
            "integrity": "sha512-q83vEjRWeJA=" } });
        let offered = npm_program(&said, "package/claude.exe").unwrap();
        let download = Download {
            address: said["dist"]["tarball"].as_str().unwrap().into(),
            checksum: Checksum::Sha512("abcdef1234567890".into()),
            local: false,
        };
        let get = Get::Program { download, packed: "package/claude.exe".into(), args: vec![] };
        assert_eq!(offered, Offered { version: "0.3.354".into(), get: Some(get) });
        let sha1_only =
            json!({ "version": "1.0.0", "dist": { "tarball": "https://x/y.tgz", "integrity": "sha1-AAAA" } });
        assert_eq!(npm_program(&sha1_only, "package/claude"), None);
    }
}
