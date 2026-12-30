//! X-ASR's model, which is too big to come with Icebow: it is downloaded the first time it is wanted,
//! and kept in Icebow's folder.

use std::{
    fs::{self, File, OpenOptions},
    io,
    os::windows::{fs::OpenOptionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicBool, Ordering},
};

use icebow_proto::ProxyMode;
use sha2::{Digest, Sha256};

const NAME: &str = "sherpa-onnx-x-asr-480ms-streaming-zipformer-transducer-zh-en-punct-int8-2026-06-05";
const RELEASES: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models";
const ARCHIVE_SIZE: u64 = 133_895_136;
const ARCHIVE_SHA256: &str = "fa5f63d618e5a01526e275a358bb7772e403f84808a4769fba52cffd8160bf74";
const FILES: [&str; 4] = ["encoder.int8.onnx", "decoder.onnx", "joiner.int8.onnx", "tokens.txt"];

static DOWNLOADING: AtomicBool = AtomicBool::new(false);

pub(super) enum Model {
    Here(PathBuf),
    Coming { percent: u8 },
}

/// Where the model is, or how much of it has come. Starts its download if nothing has yet, or goes on
/// with one that was cut short.
pub(super) fn find() -> Model {
    let kept = icebow_link::home().join("speech");
    let folder = kept.join(NAME);
    if folder.is_dir() {
        return Model::Here(folder);
    }
    let archive = kept.join("model.tar.bz2.partial");
    let percent = (arrived(&archive) * 100 / ARCHIVE_SIZE).min(99) as u8;
    if !DOWNLOADING.swap(true, Ordering::SeqCst) {
        std::thread::spawn(move || {
            match install(&archive, &folder) {
                Ok(()) => log::info!("the speech model is ready"),
                Err(why) => log::warn!("the speech model could not be downloaded: {why}"),
            }
            DOWNLOADING.store(false, Ordering::SeqCst);
        });
    }
    Model::Coming { percent }
}

fn arrived(archive: &Path) -> u64 {
    fs::metadata(archive).map_or(0, |about| about.len())
}

/// Downloads the model to `archive` and unpacks it, so that `folder` is there only once all of it is.
fn install(archive: &Path, folder: &Path) -> io::Result<()> {
    let unpacking = folder.with_extension("partial");
    fs::create_dir_all(archive.parent().unwrap_or(archive))?;
    if arrived(archive) < ARCHIVE_SIZE {
        download(archive)?;
    }
    if sha256(archive)? != ARCHIVE_SHA256 {
        fs::remove_file(archive)?;
        return Err(io::Error::other("what came is not the model"));
    }
    if unpacking.exists() {
        fs::remove_dir_all(&unpacking)?;
    }
    fs::create_dir_all(&unpacking)?;
    let mut tar = system_program("tar");
    tar.arg("-xf").arg(archive).arg("-C").arg(&unpacking).args(["--strip-components", "1"]);
    succeeded(&tar.args(FILES.map(|file| format!("{NAME}/{file}"))).output()?)?;
    fs::rename(&unpacking, folder)?;
    fs::remove_file(archive)
}

/// Goes on with the download from where `archive` ends, and again from there if it is cut short.
fn download(archive: &Path) -> io::Result<()> {
    const TRIES: usize = 3;
    const FILE_SHARE_READ: u32 = 1;
    // Nobody else can write to it meanwhile, such as another Icebow.
    let mut file = OpenOptions::new().create(true).append(true).share_mode(FILE_SHARE_READ).open(archive)?;
    let mut went = Ok(());
    for _ in 0..TRIES {
        went = fetch_rest(&mut file);
        if went.is_ok() {
            break;
        }
    }
    went
}

/// Has curl hand over what is missing from `file`, rather than write it, so that it ends when Icebow
/// does.
fn fetch_rest(file: &mut File) -> io::Result<()> {
    let proxy = icebow_link::active_subprocess_env();
    let mut curl = system_program("curl");
    for key in &proxy.remove {
        curl.env_remove(key);
    }
    curl.envs(proxy.set.iter().map(|(key, value)| (key, value)));
    if proxy.mode == ProxyMode::None {
        curl.args(["--noproxy", "*"]);
    }
    curl.args(["--fail", "--silent", "--show-error", "--location", "--proto", "=https", "--proto-redir", "=https"]);
    // Gives up on a connection that has all but stopped.
    curl.args(["--connect-timeout", "30", "--speed-limit", "1024", "--speed-time", "60"]);
    curl.arg("--continue-at").arg(file.metadata()?.len().to_string());
    curl.arg("--").arg(format!("{RELEASES}/{NAME}.tar.bz2"));
    let mut fetching = curl.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    if let Some(mut coming) = fetching.stdout.take() {
        io::copy(&mut coming, file)?;
    }
    succeeded(&fetching.wait_with_output()?)
}

/// One of the programs that come with Windows, and not another of its name that is on the path. It
/// runs without a window.
fn system_program(name: &str) -> Command {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let mut program = Command::new(Path::new(&windows).join("System32").join(name).with_extension("exe"));
    program.creation_flags(CREATE_NO_WINDOW).stdin(Stdio::null());
    program
}

fn succeeded(ran: &Output) -> io::Result<()> {
    if ran.status.success() {
        return Ok(());
    }
    Err(io::Error::other(String::from_utf8_lossy(&ran.stderr).trim().to_owned()))
}

fn sha256(file: &Path) -> io::Result<String> {
    let mut hasher = Sha256::new();
    io::copy(&mut File::open(file)?, &mut hasher)?;
    Ok(hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
}
