//! Runs GitHub's own program, `gh`, which is signed in as the person.

use std::{path::Path, process::Stdio, time::Duration};

use anyhow::{Context, Result, bail};
use serde_json::Value;
use tokio::io::AsyncWriteExt;

pub(super) const ASKS_FOR: Duration = Duration::from_secs(20);

pub(super) const MUTATES_FOR: Duration = Duration::from_secs(30);

fn gh() -> std::ffi::OsString {
    if let Some(explicit) = crate::current_host_overrides().and_then(|o| o.gh.clone()) {
        return explicit.into_os_string();
    }
    if let Some(explicit) = std::env::var_os("ICEBOW_GH").filter(|v| !v.is_empty()) {
        return explicit;
    }
    #[cfg(windows)]
    {
        if let Some(path) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path) {
                let candidate = dir.join("gh.exe");
                if candidate.is_file() {
                    return candidate.into_os_string();
                }
            }
        }
        let mut fallbacks = Vec::new();
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            fallbacks.push(std::path::PathBuf::from(pf).join("GitHub CLI").join("gh.exe"));
        }
        if let Some(pf86) = std::env::var_os("ProgramFiles(x86)") {
            fallbacks.push(std::path::PathBuf::from(pf86).join("GitHub CLI").join("gh.exe"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            fallbacks.push(std::path::PathBuf::from(local).join("Programs").join("GitHub CLI").join("gh.exe"));
        }
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            fallbacks.push(std::path::PathBuf::from(profile).join("scoop").join("shims").join("gh.exe"));
        }
        fallbacks.push(std::path::PathBuf::from(r"C:\ProgramData\chocolatey\bin\gh.exe"));
        if let Some(found) = fallbacks.into_iter().find(|p| p.is_file()) {
            return found.into_os_string();
        }
    }
    "gh".into()
}

fn gh_command(folder: &Path, args: &[&str]) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(gh());
    crate::http::apply_proxy_env(&mut cmd);
    if let Some(fake_ci) = crate::current_host_overrides().and_then(|o| o.fake_ci.clone()) {
        cmd.env("ICEBOW_FAKE_CI", fake_ci);
    }
    cmd.args(args)
        .current_dir(folder)
        .env("GH_PROMPT_DISABLED", "1")
        .env("NO_COLOR", "1")
        .env("GH_PAGER", "")
        .env("PAGER", "")
        .env("GIT_TERMINAL_PROMPT", "0")
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    cmd
}

/// Whether GitHub CLI is on this computer. Whether it is signed in takes asking it.
pub(crate) fn gh_installed() -> bool {
    let gh = std::path::PathBuf::from(gh());
    let on_path =
        || std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|dir| dir.join(&gh).is_file()));
    gh.is_file() || on_path()
}

/// Runs `gh` with `args` in `folder`, and gives what it wrote, or why it failed.
pub(super) async fn run(folder: &Path, args: &[&str], within: Duration) -> Result<Vec<u8>> {
    run_fed(folder, args, None, within).await
}

/// Runs `gh` as [`run`] does, with `input` for it to read.
pub(super) async fn run_fed(folder: &Path, args: &[&str], input: Option<&[u8]>, within: Duration) -> Result<Vec<u8>> {
    let mut gh = gh_command(folder, args);
    gh.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() });
    gh.stdout(Stdio::piped()).stderr(Stdio::piped());
    let asked = async {
        let mut gh = gh.spawn().context("Could not run `gh`. Install GitHub CLI and sign in with `gh auth login`.")?;
        if let Some((mut stdin, input)) = gh.stdin.take().zip(input) {
            stdin.write_all(input).await.context("Could not send input to `gh`.")?;
        }
        gh.wait_with_output().await.context("Could not read `gh` output.")
    };
    let told = tokio::time::timeout(within, asked).await.context("GitHub (`gh`) did not answer in time.")??;
    if !told.status.success() {
        let why = String::from_utf8_lossy(&told.stderr).trim().to_owned();
        bail!("{}", if why.is_empty() { "GitHub (`gh`) returned an error.".to_owned() } else { why });
    }
    Ok(told.stdout)
}

/// What `gh` answers in `folder`, read as JSON; nothing when it could not be run, failed or took
/// too long.
pub(in crate::files) async fn ask(folder: &Path, args: &[&str]) -> Option<Value> {
    ask_json(folder, args).await.ok()
}

pub(super) async fn ask_json(folder: &Path, args: &[&str]) -> Result<Value> {
    read(&run(folder, args, ASKS_FOR).await?)
}

/// The file at `address`, a path of GitHub's API or a page of github.com, byte for byte.
pub(crate) async fn raw(folder: &Path, address: &str) -> Result<Vec<u8>> {
    // `gh` rewrites the bytes of an answer whose type says JSON, as `application/vnd.github.raw+json` does.
    run(folder, &["api", "--method", "GET", "-H", "Accept: application/vnd.github.raw", address], ASKS_FOR).await
}

/// Asks GitHub the GraphQL `query`, with `vars` and the `number` of what it is about.
pub(super) async fn graphql(
    folder: &Path,
    query: &str,
    vars: &[(&str, &str)],
    number: Option<u64>,
    within: Duration,
) -> Result<Value> {
    let query = format!("query={query}");
    let vars: Vec<String> = vars.iter().map(|(name, value)| format!("{name}={value}")).collect();
    let number = number.map(|number| format!("number={number}"));
    let mut args = vec!["api", "graphql", "-f", query.as_str()];
    args.extend(vars.iter().flat_map(|var| ["-f", var.as_str()]));
    args.extend(number.iter().flat_map(|number| ["-F", number.as_str()]));
    read(&run(folder, &args, within).await?)
}

/// Asks GitHub the GraphQL `query` of item `number` of the repository `slug`.
pub(super) async fn graphql_of(folder: &Path, slug: &str, query: &str, number: u64) -> Result<Value> {
    let (owner, name) = slug.split_once('/').context("This repository is not on GitHub.")?;
    graphql(folder, query, &[("owner", owner), ("name", name)], Some(number), ASKS_FOR).await
}

fn read(told: &[u8]) -> Result<Value> {
    serde_json::from_slice(told).context("GitHub (`gh`) returned unexpected output.")
}
