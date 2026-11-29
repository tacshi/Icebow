//! Copies of agents that the host installs itself, from an ACP registry, as T3 Code does
//! (`docs/agent-adapter.md`, "Finding agents"). The registry names each agent's latest
//! version and how each kind of computer gets it: an archive to unpack, checked against the
//! digest the registry gives, or an npm package. A copy is the host's alone: it goes in the
//! agent's own folder under the host's, a folder per version, and nothing is installed for the
//! whole computer. A small receipt beside the versions says which one is whole and how it
//! starts; once a newer one is in place, the one before it stays and the rest are removed.
//!
//! It is the layer under the agents a host knows (`known`): how this computer's programs are
//! found and run, a person's own agent among them.

use std::{
    io,
    path::{Component, Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::process::Command;

/// Where the ACP Registry is published.
pub(crate) const ACP_REGISTRY: &str = "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";

/// How long reading a registry may take, and fetching and installing an agent.
const READING: Duration = Duration::from_secs(30);
const INSTALLING: Duration = Duration::from_secs(600);

/// The receipt of the copy that is whole, beside its versions.
const RECEIPT: &str = "installed.json";

/// A copy the host installed: its version, and the command that starts it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Installed {
    pub version: String,
    pub command: Vec<String>,
}

impl Installed {
    /// The copy in `folder`, an agent's own under the host's, if one was installed whole and its
    /// program is still there.
    pub(crate) fn kept(folder: &Path) -> Option<Installed> {
        let receipt: Value = serde_json::from_str(&std::fs::read_to_string(folder.join(RECEIPT)).ok()?).ok()?;
        let version = receipt["version"].as_str()?.to_owned();
        let command: Vec<String> = serde_json::from_value(receipt["command"].clone()).ok()?;
        let there = command.first().is_some_and(|program| Path::new(program).is_file());
        there.then_some(Installed { version, command })
    }
}

/// The agents a registry lists, as it said when it was read.
pub(crate) struct Registry(Value);

impl Registry {
    /// Reads the registry at `address`, an `https:` address or a `file:` one.
    pub(crate) async fn read(address: &str) -> Result<Registry> {
        let mut curl = Command::new("curl");
        curl.args(["--fail", "--silent", "--show-error", "--location", "--max-time"])
            .arg(READING.as_secs().to_string())
            .arg(address);
        let said = run(curl, READING, "curl").await.context("Tern could not read the list of agents to install")?;
        let listed = serde_json::from_slice(&said).context("The list of agents to install could not be read")?;
        Ok(Registry(listed))
    }

    /// What it offers this computer of the agent it lists as `id`, if it lists one.
    pub(crate) fn offered(&self, id: &str) -> Option<Offered> {
        let agents = self.0["agents"].as_array()?;
        let agent = agents.iter().find(|agent| agent["id"].as_str() == Some(id))?;
        let version = agent["version"].as_str()?.to_owned();
        let ways = &agent["distribution"];
        let args = |way: &Value| serde_json::from_value::<Vec<String>>(way["args"].clone()).unwrap_or_default();
        // An archive built for this computer, where the registry says what it must hash to;
        // else the package npm installs anywhere.
        let archive = this_computer().map(|target| &ways["binary"][target]).and_then(|built| {
            Some(Get::Archive {
                address: built["archive"].as_str()?.to_owned(),
                sha256: built["sha256"].as_str()?.to_ascii_lowercase(),
                program: built["cmd"].as_str()?.to_owned(),
                args: args(built),
            })
        });
        let npm = || {
            let package = &ways["npx"];
            Some(Get::Npm { package: package["package"].as_str()?.to_owned(), args: args(package) })
        };
        Some(Offered { version, get: archive.or_else(npm) })
    }
}

/// One agent as a registry offers it to this computer: its latest version, and how this
/// computer gets it, if it can.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Offered {
    pub version: String,
    get: Option<Get>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Get {
    /// An archive to download and unpack, the SHA-256 it must have, and the program in it that
    /// starts the agent, with what follows that program.
    Archive { address: String, sha256: String, program: String, args: Vec<String> },
    /// An npm package, at its exact version, with what follows its program.
    Npm { package: String, args: Vec<String> },
}

impl Offered {
    /// Installs this version as `called` into `folder`, the agent's own under the host's.
    /// `program` is what its npm package calls the program that starts it. The versions
    /// installed before are removed once this one is in place.
    pub(crate) async fn install(&self, folder: &Path, program: &str, called: &str) -> Result<Installed> {
        let Some(get) = &self.get else { bail!("There is no {called} for this kind of computer to install.") };
        if self.version.starts_with('.')
            || !self.version.chars().all(|c| c.is_ascii_alphanumeric() || ".-+_".contains(c))
        {
            bail!("The list of agents to install gives {called} a version Tern cannot use.")
        }
        let partial = folder.join(format!(".{}.partial", self.version));
        let place = folder.join(&self.version);
        let _ = tokio::fs::remove_dir_all(&partial).await;
        tokio::fs::create_dir_all(&partial).await.context("Tern could not make a folder for it")?;
        let fetched = match get {
            Get::Archive { address, sha256, program, args } => {
                unpack(address, sha256, program, &partial, called).await.map(|program| (program, args.clone()))
            }
            Get::Npm { package, args } => {
                npm_install(package, program, &partial, called).await.map(|program| (program, args.clone()))
            }
        };
        let (within, args) = match fetched {
            Ok(fetched) => fetched,
            Err(failed) => {
                let _ = tokio::fs::remove_dir_all(&partial).await;
                return Err(failed);
            }
        };
        let _ = tokio::fs::remove_dir_all(&place).await;
        tokio::fs::rename(&partial, &place).await.context("Tern could not put it in place")?;
        let program = place.join(within).to_string_lossy().into_owned();
        let installed =
            Installed { version: self.version.clone(), command: std::iter::once(program).chain(args).collect() };
        let before = Installed::kept(folder).map(|before| before.version);
        keep_receipt(folder, &installed).await?;
        // The version before stays, for a session whose agent still runs from it.
        forget_all_but(folder, &[Some(self.version.as_str()), before.as_deref()]).await;
        Ok(installed)
    }
}

/// Whether version `a` is newer than `b`: their numbers compared in order, and where those are
/// the same, a release is newer than any version before it (`1.2.0` than `1.2.0-beta.1`).
pub(crate) fn newer(a: &str, b: &str) -> bool {
    let read = |version: &str| {
        let version = version.trim().trim_start_matches('v');
        let (release, before) = version.split_once('-').map_or((version, None), |(release, tag)| (release, Some(tag)));
        let numbers: Vec<u64> = release.split(['.', '+']).map_while(|part| part.parse().ok()).collect();
        (numbers, before.is_none())
    };
    read(a) > read(b)
}

/// Where a program called `name` is on this user's path, if it is. On Windows a program has an
/// ending (`.exe`, `.cmd`) its name is given without.
pub(super) fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let endings: &[&str] = if cfg!(windows) { &["", ".exe", ".cmd", ".bat"] } else { &[""] };
    std::env::split_paths(&path)
        .flat_map(|folder| endings.iter().map(move |ending| folder.join(format!("{name}{ending}"))))
        .find(|program| program.is_file())
}

/// The name the registry gives this kind of computer's builds.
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

/// Runs `command` until it ends, for `within` at most, and gives what it printed. Where it
/// fails, the error is the last line it wrote of why, after `who` (the program, as a person
/// knows it).
async fn run(mut command: Command, within: Duration, who: &str) -> Result<Vec<u8>> {
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let output = match tokio::time::timeout(within, command.output()).await {
        Err(_) => bail!("{who} took longer than {} minutes", within.as_secs().div_ceil(60)),
        Ok(Err(error)) if error.kind() == io::ErrorKind::NotFound => bail!("{who} is not on this computer"),
        Ok(Err(error)) => bail!("{who} could not start: {error}"),
        Ok(Ok(output)) => output,
    };
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr);
        let why = said.lines().map(str::trim).rfind(|line| !line.is_empty()).unwrap_or("it failed").to_owned();
        bail!("{who}: {why}")
    }
    Ok(output.stdout)
}

/// Downloads the archive at `address` into `into`, checks it hashes to `sha256`, and unpacks
/// it there. Gives where `program` is within, once it is there and may be run.
async fn unpack(address: &str, sha256: &str, program: &str, into: &Path, called: &str) -> Result<PathBuf> {
    let within =
        inside(program).with_context(|| format!("The list of agents to install names no program of {called}'s"))?;
    let archive = into.join(if address.ends_with(".zip") { "download.zip" } else { "download.tar.gz" });
    let mut curl = Command::new("curl");
    curl.args(["--fail", "--silent", "--show-error", "--location", "--max-time"])
        .arg(INSTALLING.as_secs().to_string())
        .arg("--output")
        .arg(&archive)
        .arg(address);
    run(curl, INSTALLING, "curl").await.with_context(|| format!("Tern could not download {called}"))?;
    let hashed = {
        let archive = archive.clone();
        tokio::task::spawn_blocking(move || -> io::Result<String> {
            let mut hasher = Sha256::new();
            io::copy(&mut std::fs::File::open(archive)?, &mut hasher)?;
            Ok(hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
        })
        .await??
    };
    if hashed != sha256 {
        bail!("What was downloaded is not the {called} the list of agents names, so it was not installed.")
    }
    let mut tar = Command::new("tar");
    tar.arg("-xf").arg(&archive).arg("-C").arg(into);
    run(tar, INSTALLING, "tar").await.with_context(|| format!("Tern could not unpack {called}"))?;
    let _ = tokio::fs::remove_file(&archive).await;
    let program = into.join(&within);
    if !program.is_file() {
        bail!("{called} was downloaded, and its program was not in it.")
    }
    runnable(&program)?;
    Ok(within)
}

/// Installs the npm `package` into `into`, as a folder of npm's own that is nobody else's.
/// Gives where its `program` is within.
async fn npm_install(package: &str, program: &str, into: &Path, called: &str) -> Result<PathBuf> {
    let npm = if cfg!(windows) { "npm.cmd" } else { "npm" };
    let Some(npm) = on_path(npm) else {
        bail!("Installing {called} takes npm, which comes with Node.js. Install Node.js, then try again.")
    };
    let mut install = Command::new(npm);
    install.args(["install", "--global", "--no-fund", "--no-audit", "--prefix"]).arg(into).arg(package);
    run(install, INSTALLING, "npm").await.with_context(|| format!("npm could not install {called}"))?;
    // npm puts the programs of what it installs with `--global` beside the packages on
    // Windows, and in `bin` elsewhere.
    let within = if cfg!(windows) { PathBuf::from(format!("{program}.cmd")) } else { Path::new("bin").join(program) };
    if !into.join(&within).exists() {
        bail!("npm installed {called}, and its program {program} was not there.")
    }
    Ok(within)
}

/// Where a program named in an archive is, within the folder it is unpacked into: only a path
/// that stays inside it.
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

/// Makes a program that was unpacked one that may be run.
fn runnable(program: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(program)?.permissions();
        permissions.set_mode(permissions.mode() | 0o755);
        std::fs::set_permissions(program, permissions)?;
    }
    #[cfg(not(unix))]
    let _ = program;
    Ok(())
}

/// Writes which copy is whole, all at once: a receipt half written is no receipt.
async fn keep_receipt(folder: &Path, installed: &Installed) -> Result<()> {
    let receipt = json!({ "version": installed.version, "command": installed.command });
    let writing = folder.join(format!(".{RECEIPT}"));
    tokio::fs::write(&writing, receipt.to_string()).await.context("Tern could not note what it installed")?;
    tokio::fs::rename(&writing, folder.join(RECEIPT)).await.context("Tern could not note what it installed")?;
    Ok(())
}

/// Removes every version in `folder` but those `kept`, and what was left half installed. One
/// that cannot be removed now (on Windows, while an agent runs from it) goes another time.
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
        let registry = Registry(json!({ "agents": [
            { "id": "both", "version": "1.0.0", "distribution": {
                "binary": { target: { "archive": "https://example.com/a.zip", "cmd": "./a", "sha256": "AB12" } },
                "npx": { "package": "a@1.0.0" } } },
            { "id": "package", "version": "2.0.0", "distribution": { "npx": { "package": "b@2.0.0", "args": ["--acp"] } } },
            { "id": "unchecked", "version": "3.0.0", "distribution": {
                "binary": { target: { "archive": "https://example.com/c.zip", "cmd": "./c" } } } },
        ] }));
        let both = registry.offered("both").unwrap();
        let archive = Get::Archive {
            address: "https://example.com/a.zip".into(),
            sha256: "ab12".into(),
            program: "./a".into(),
            args: vec![],
        };
        assert_eq!(both, Offered { version: "1.0.0".into(), get: Some(archive) });
        let package = registry.offered("package").unwrap();
        assert_eq!(package.get, Some(Get::Npm { package: "b@2.0.0".into(), args: vec!["--acp".into()] }));
        // An archive the registry gives no digest for is not one Tern installs.
        assert_eq!(registry.offered("unchecked").unwrap().get, None);
        assert_eq!(registry.offered("absent"), None);
    }
}
