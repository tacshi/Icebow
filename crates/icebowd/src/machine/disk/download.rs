//! Files Icebow downloads: checked against the hash they must have, and unpacked.

use std::{
    io,
    path::{Component, Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use icebow_proto::Fetched;
use sha2::{Digest, Sha256, Sha512};
use tokio::process::Command;

/// How long a download, or unpacking or installing what came, may take.
pub(crate) const INSTALLING: Duration = Duration::from_secs(600);
/// How often a download is looked at while it comes, to say how much of it has.
const WATCHED: Duration = Duration::from_millis(250);

/// Who hears how much of a download has arrived, as it comes.
pub(crate) type Arrived<'a> = &'a (dyn Fn(Fetched) + Sync);

/// A file to download, what it must hash to, and whether it may be on this computer, as the
/// files a list read from a file names are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Download {
    pub(crate) address: String,
    pub(crate) checksum: Checksum,
    pub(crate) local: bool,
}

/// What a download must hash to, in hex, as the list that offers it says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Checksum {
    Sha256(String),
    Sha512(String),
}

/// The one protocol curl may use for `address`: https, or files where `allow_file` lets a test use them.
pub(crate) fn curl_proto(address: &str, allow_file: bool) -> Result<&'static str> {
    if address.starts_with("https://") {
        Ok("=https")
    } else if allow_file && address.starts_with("file://") {
        Ok("=file")
    } else {
        bail!("Icebow only downloads over https://.")
    }
}

/// What `command`, called `who`, wrote to its output, or why it failed.
pub(crate) async fn run(command: Command, within: Duration, who: &str) -> Result<Vec<u8>> {
    run_watching(command, within, who, || {}).await
}

/// Runs `command` as [`run`] does, calling `watch` now and then while it runs.
async fn run_watching(mut command: Command, within: Duration, who: &str, watch: impl Fn()) -> Result<Vec<u8>> {
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let child = match command.spawn() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => bail!("{who} is not on this computer"),
        Err(error) => bail!("{who} could not start: {error}"),
        Ok(child) => child,
    };
    let finished = child.wait_with_output();
    tokio::pin!(finished);
    let mut every = tokio::time::interval(WATCHED);
    let ends = tokio::time::Instant::now() + within;
    let output = loop {
        tokio::select! {
            output = &mut finished => break output.with_context(|| format!("{who} could not finish"))?,
            _ = every.tick() => watch(),
            () = tokio::time::sleep_until(ends) => {
                bail!("{who} took longer than {} minutes", within.as_secs().div_ceil(60))
            }
        }
    };
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr);
        let why = said.lines().map(str::trim).rfind(|line| !line.is_empty()).unwrap_or("it failed").to_owned();
        bail!("{who}: {why}")
    }
    Ok(output.stdout)
}

impl Download {
    /// The end of its address, past its last slash and before any query.
    fn name(&self) -> &str {
        let path = self.address.split(['?', '#']).next().unwrap_or(&self.address);
        path.rsplit('/').next().unwrap_or(path)
    }

    fn zipped(&self) -> bool {
        self.name().ends_with(".zip")
    }

    /// Whether it is an archive, as the end of its address says: a zip or a tarball.
    pub(crate) fn packed(&self) -> bool {
        let name = self.name();
        self.zipped() || name.ends_with(".tar") || name.ends_with(".tgz") || name.contains(".tar.")
    }

    /// Downloads it to `to`, telling `arrived` how much of it has as it comes, and keeps it only if
    /// it hashes as it should.
    pub(crate) async fn fetch(&self, to: &Path, called: &str, arrived: Arrived<'_>) -> Result<()> {
        let proto = curl_proto(&self.address, self.local)?;
        let heard = to.with_extension("headers");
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
        .arg(INSTALLING.as_secs().to_string())
        .arg("--dump-header")
        .arg(&heard)
        .arg("--output")
        .arg(to)
        .arg("--")
        .arg(&self.address);
        let watch = || {
            let done = std::fs::metadata(to).map_or(0, |about| about.len());
            let of = std::fs::read_to_string(&heard).ok().and_then(|headers| size_said(&headers)).unwrap_or(0);
            arrived(Fetched { done, of });
        };
        let ran = run_watching(curl, INSTALLING, "curl", watch).await;
        let _ = tokio::fs::remove_file(&heard).await;
        ran.with_context(|| format!("Icebow could not download {called}"))?;
        let (checksum, file) = (self.checksum.clone(), to.to_owned());
        if !tokio::task::spawn_blocking(move || checksum.matches(&file)).await?? {
            let _ = tokio::fs::remove_file(to).await;
            bail!("What was downloaded is not the {called} that was offered, so it was not installed.")
        }
        Ok(())
    }

    /// Downloads the archive it is into `into`, and unpacks it there.
    pub(crate) async fn unpack_into(&self, into: &Path, called: &str, arrived: Arrived<'_>) -> Result<()> {
        let archive = into.join(if self.zipped() { "download.zip" } else { "download.tar.gz" });
        self.fetch(&archive, called, arrived).await?;
        if cfg!(target_os = "linux") && self.zipped() {
            let mut unzip = Command::new("unzip");
            unzip.args(["-q", "-o"]).arg(&archive).arg("-d").arg(into);
            run(unzip, INSTALLING, "unzip").await.with_context(|| format!("Icebow could not unpack {called}"))?;
        } else {
            let mut tar = Command::new("tar");
            tar.arg("-xf").arg(&archive).arg("-C").arg(into);
            run(tar, INSTALLING, "tar").await.with_context(|| format!("Icebow could not unpack {called}"))?;
        }
        let _ = tokio::fs::remove_file(&archive).await;
        Ok(())
    }
}

impl Checksum {
    /// Whether the file at `path` hashes to it.
    fn matches(&self, path: &Path) -> io::Result<bool> {
        fn hex<D: Digest + io::Write>(path: &Path) -> io::Result<String> {
            let mut hasher = D::new();
            io::copy(&mut std::fs::File::open(path)?, &mut hasher)?;
            Ok(hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
        }
        Ok(match self {
            Checksum::Sha256(wanted) => hex::<Sha256>(path)? == *wanted,
            Checksum::Sha512(wanted) => hex::<Sha512>(path)? == *wanted,
        })
    }
}

/// The size of what the last response in `headers` brings, as curl writes them while it follows
/// redirects: a block of them a response, each begun by its status line.
fn size_said(headers: &str) -> Option<u64> {
    let mut size = None;
    for line in headers.lines() {
        if line.starts_with("HTTP/") {
            size = None;
        } else if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            size = value.trim().parse().ok();
        }
    }
    size
}

/// Makes sure the program at `within` is a file inside `into`, and lets it run.
pub(crate) fn in_place(into: &Path, within: &Path, called: &str) -> Result<()> {
    let canonical_into = std::fs::canonicalize(into)?;
    let canonical_program = std::fs::canonicalize(into.join(within))
        .with_context(|| format!("{called} was downloaded, and its program was not in it."))?;
    if !canonical_program.starts_with(&canonical_into) || !canonical_program.is_file() {
        bail!("{called} was downloaded, and its program was not in it.")
    }
    runnable(&canonical_program)?;
    Ok(())
}

/// `program` as a path that stays inside the folder it is joined to, or nothing.
pub(crate) fn inside(program: &str) -> Option<PathBuf> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_downloads_size_is_what_the_last_response_its_redirects_led_to_says() {
        let redirected = "HTTP/2 302\r\nlocation: https://objects.example/agent.tar.gz\r\ncontent-length: 0\r\n\r\n\
                          HTTP/2 200\r\nContent-Type: application/gzip\r\nContent-Length: 48213\r\n\r\n";
        assert_eq!(size_said(redirected), Some(48213));
        assert_eq!(size_said("HTTP/2 302\r\ncontent-length: 9\r\n\r\nHTTP/2 200\r\n"), None, "not said yet");
        assert_eq!(size_said(""), None);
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
    fn a_download_is_an_archive_as_the_end_of_its_address_says() {
        let at =
            |address: &str| Download { address: address.into(), checksum: Checksum::Sha512("".into()), local: false };
        let releases = "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.5.21-6662629461196800";
        assert!(!at(&format!("{releases}/windows-x64/cli_windows_x64.exe")).packed());
        assert!(at(&format!("{releases}/darwin-arm/cli_mac_arm64.tar.gz")).packed());
        let zip = at("https://example.com/agent.zip?signed=1");
        assert!(zip.packed() && zip.zipped());
        assert!(at("https://example.com/agent.tgz").packed() && !at("https://example.com/agent.tgz").zipped());
        assert!(!at("https://example.com/v1.tar.d/agent").packed());
    }

    #[test]
    fn a_download_is_what_was_offered_only_if_it_hashes_to_what_its_list_says() {
        let file = std::env::temp_dir().join(format!("icebow-checksum-{}", std::process::id()));
        std::fs::write(&file, "agy").unwrap();
        let sha256 = "61eb22142a9ded8ad2b2fbee224cf31ea25c7b1af74486583069b6ba610551f1";
        let sha512 = "7baa44339e51c561007abe3b020b359bc931399c6a54015b79451681e51721b5\
                      5332027b6771eac4f775e2e75a39cf5fd1ed9549b060659b26e121a6f752f5e9";
        assert!(Checksum::Sha256(sha256.into()).matches(&file).unwrap());
        assert!(Checksum::Sha512(sha512.into()).matches(&file).unwrap());
        assert!(!Checksum::Sha512(sha256.into()).matches(&file).unwrap());
        assert!(!Checksum::Sha256(sha256.replace('6', "7")).matches(&file).unwrap());
        let _ = std::fs::remove_file(&file);
    }
}
