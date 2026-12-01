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

pub(crate) const ACP_REGISTRY: &str = "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";

const READING: Duration = Duration::from_secs(30);
const INSTALLING: Duration = Duration::from_secs(600);

const RECEIPT: &str = "installed.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Installed {
    pub version: String,
    pub command: Vec<String>,
}

impl Installed {
    pub(crate) fn kept(folder: &Path) -> Option<Installed> {
        let receipt: Value = serde_json::from_str(&std::fs::read_to_string(folder.join(RECEIPT)).ok()?).ok()?;
        let version = receipt["version"].as_str()?.to_owned();
        let command: Vec<String> = serde_json::from_value(receipt["command"].clone()).ok()?;
        let there = command.first().is_some_and(|program| Path::new(program).is_file());
        there.then_some(Installed { version, command })
    }
}

pub(crate) struct Registry {
    listed: Value,
    local: bool,
}

fn curl_proto(address: &str, allow_file: bool) -> Result<&'static str> {
    if address.starts_with("https://") {
        Ok("=https")
    } else if allow_file && address.starts_with("file://") {
        Ok("=file")
    } else {
        bail!("Gannet only downloads agents over https://.")
    }
}

impl Registry {
    pub(crate) async fn read(address: &str) -> Result<Registry> {
        let local = address.starts_with("file://");
        let proto = curl_proto(address, local)?;
        let mut curl = Command::new("curl");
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
        let said = run(curl, READING, "curl").await.context("Gannet could not read the list of agents to install")?;
        let listed = serde_json::from_slice(&said).context("The list of agents to install could not be read")?;
        Ok(Registry { listed, local })
    }

    pub(crate) fn offered(&self, id: &str) -> Option<Offered> {
        let agents = self.listed["agents"].as_array()?;
        let agent = agents.iter().find(|agent| agent["id"].as_str() == Some(id))?;
        let version = agent["version"].as_str()?.to_owned();
        let ways = &agent["distribution"];
        let args = |way: &Value| serde_json::from_value::<Vec<String>>(way["args"].clone()).unwrap_or_default();
        let archive = this_computer().map(|target| &ways["binary"][target]).and_then(|built| {
            Some(Get::Archive {
                address: built["archive"].as_str()?.to_owned(),
                sha256: built["sha256"].as_str()?.to_ascii_lowercase(),
                program: built["cmd"].as_str()?.to_owned(),
                args: args(built),
                local: self.local,
            })
        });
        let npm = || {
            let package = &ways["npx"];
            Some(Get::Npm { package: package["package"].as_str()?.to_owned(), args: args(package) })
        };
        Some(Offered { version, get: archive.or_else(npm) })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Offered {
    pub version: String,
    get: Option<Get>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Get {
    Archive { address: String, sha256: String, program: String, args: Vec<String>, local: bool },
    Npm { package: String, args: Vec<String> },
}

impl Offered {
    pub(crate) async fn install(&self, folder: &Path, program: &str, called: &str) -> Result<Installed> {
        let Some(get) = &self.get else { bail!("There is no {called} for this kind of computer to install.") };
        if self.version.is_empty()
            || self.version.starts_with('.')
            || !self.version.chars().all(|c| c.is_ascii_alphanumeric() || ".-+_".contains(c))
        {
            bail!("The list of agents to install gives {called} a version Gannet cannot use.")
        }
        let partial = folder.join(format!(".{}.partial", self.version));
        let place = folder.join(&self.version);
        let _ = tokio::fs::remove_dir_all(&partial).await;
        tokio::fs::create_dir_all(&partial).await.context("Gannet could not make a folder for it")?;
        let fetched = match get {
            Get::Archive { address, sha256, program, args, local } => {
                unpack(address, sha256, program, &partial, called, *local).await.map(|program| (program, args.clone()))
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
        tokio::fs::rename(&partial, &place).await.context("Gannet could not put it in place")?;
        let program = place.join(within).to_string_lossy().into_owned();
        let installed =
            Installed { version: self.version.clone(), command: std::iter::once(program).chain(args).collect() };
        let before = Installed::kept(folder).map(|before| before.version);
        keep_receipt(folder, &installed).await?;
        forget_all_but(folder, &[Some(self.version.as_str()), before.as_deref()]).await;
        Ok(installed)
    }
}

pub(crate) fn newer(a: &str, b: &str) -> bool {
    fn read(version: &str) -> (Vec<u64>, bool, &str) {
        let version = version.trim().trim_start_matches('v');
        let version = version.split_once('+').map_or(version, |(before_build, _)| before_build);
        let (release, before) = version.split_once('-').map_or((version, None), |(release, tag)| (release, Some(tag)));
        let numbers: Vec<u64> = release.split('.').map_while(|part| part.parse().ok()).collect();
        (numbers, before.is_none(), before.unwrap_or(""))
    }
    read(a) > read(b)
}

pub(super) fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let endings: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat", ""] } else { &[""] };
    std::env::split_paths(&path)
        .flat_map(|folder| endings.iter().map(move |ending| folder.join(format!("{name}{ending}"))))
        .find(|program| is_executable(program))
}

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else { return false };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    true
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

async fn unpack(
    address: &str,
    sha256: &str,
    program: &str,
    into: &Path,
    called: &str,
    allow_file: bool,
) -> Result<PathBuf> {
    let proto = curl_proto(address, allow_file)?;
    let within =
        inside(program).with_context(|| format!("The list of agents to install names no program of {called}'s"))?;
    let path_part = address.split(['?', '#']).next().unwrap_or(address);
    let is_zip = path_part.ends_with(".zip");
    let archive = into.join(if is_zip { "download.zip" } else { "download.tar.gz" });
    let mut curl = Command::new("curl");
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
    .arg(INSTALLING.as_secs().to_string())
    .arg("--output")
    .arg(&archive)
    .arg("--")
    .arg(address);
    run(curl, INSTALLING, "curl").await.with_context(|| format!("Gannet could not download {called}"))?;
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
    if cfg!(target_os = "linux") && is_zip {
        let mut unzip = Command::new("unzip");
        unzip.args(["-q", "-o"]).arg(&archive).arg("-d").arg(into);
        run(unzip, INSTALLING, "unzip").await.with_context(|| format!("Gannet could not unpack {called}"))?;
    } else {
        let mut tar = Command::new("tar");
        tar.arg("-xf").arg(&archive).arg("-C").arg(into);
        run(tar, INSTALLING, "tar").await.with_context(|| format!("Gannet could not unpack {called}"))?;
    }
    let _ = tokio::fs::remove_file(&archive).await;
    let program = into.join(&within);
    let canonical_into = std::fs::canonicalize(into)?;
    let canonical_program = std::fs::canonicalize(&program)
        .with_context(|| format!("{called} was downloaded, and its program was not in it."))?;
    if !canonical_program.starts_with(&canonical_into) || !canonical_program.is_file() {
        bail!("{called} was downloaded, and its program was not in it.")
    }
    runnable(&canonical_program)?;
    Ok(within)
}

async fn npm_install(package: &str, program: &str, into: &Path, called: &str) -> Result<PathBuf> {
    if package.is_empty() || package.starts_with('-') {
        bail!("The list of agents to install gives {called} a package name Gannet cannot use.")
    }
    let npm = if cfg!(windows) { "npm.cmd" } else { "npm" };
    let Some(npm) = on_path(npm) else {
        bail!("Installing {called} takes npm, which comes with Node.js. Install Node.js, then try again.")
    };
    let mut install = Command::new(npm);
    install.args(["install", "--global", "--no-fund", "--no-audit", "--prefix"]).arg(into).arg("--").arg(package);
    run(install, INSTALLING, "npm").await.with_context(|| format!("npm could not install {called}"))?;
    let within = if cfg!(windows) { PathBuf::from(format!("{program}.cmd")) } else { Path::new("bin").join(program) };
    if !into.join(&within).exists() {
        bail!("npm installed {called}, and its program {program} was not there.")
    }
    Ok(within)
}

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

async fn keep_receipt(folder: &Path, installed: &Installed) -> Result<()> {
    let receipt = json!({ "version": installed.version, "command": installed.command });
    let writing = folder.join(format!(".{RECEIPT}"));
    tokio::fs::write(&writing, receipt.to_string()).await.context("Gannet could not note what it installed")?;
    tokio::fs::rename(&writing, folder.join(RECEIPT)).await.context("Gannet could not note what it installed")?;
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
                "binary": { target: { "archive": "https://example.com/a.zip", "cmd": "./a", "sha256": "AB12" } },
                "npx": { "package": "a@1.0.0" } } },
            { "id": "package", "version": "2.0.0", "distribution": { "npx": { "package": "b@2.0.0", "args": ["--acp"] } } },
            { "id": "unchecked", "version": "3.0.0", "distribution": {
                "binary": { target: { "archive": "https://example.com/c.zip", "cmd": "./c" } } } },
        ] }),
            local: false,
        };
        let both = registry.offered("both").unwrap();
        let archive = Get::Archive {
            address: "https://example.com/a.zip".into(),
            sha256: "ab12".into(),
            program: "./a".into(),
            args: vec![],
            local: false,
        };
        assert_eq!(both, Offered { version: "1.0.0".into(), get: Some(archive) });
        let package = registry.offered("package").unwrap();
        assert_eq!(package.get, Some(Get::Npm { package: "b@2.0.0".into(), args: vec!["--acp".into()] }));
        assert_eq!(registry.offered("unchecked").unwrap().get, None);
        assert_eq!(registry.offered("absent"), None);
    }
}
