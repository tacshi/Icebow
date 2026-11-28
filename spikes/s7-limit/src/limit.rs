//! A write limit for commands, on macOS: Seatbelt lets a command do anything except write
//! outside the folders it is given, and the system log says which writes were stopped.

use std::{
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use serde_json::Value;

/// Where a command may write. Everything else it may still read, run and reach over the network.
#[derive(Clone)]
pub struct Limit {
    /// The Work's folders.
    pub work: Vec<PathBuf>,
    /// Folders let through on top: caches that tools keep outside a project.
    pub extra: Vec<PathBuf>,
}

/// Temporary folders and the devices every program writes to.
fn always() -> Vec<String> {
    let mut rules = vec![
        r#"(subpath "/private/tmp")"#.to_owned(),
        r#"(subpath "/private/var/tmp")"#.to_owned(),
        r#"(literal "/dev/null")"#.to_owned(),
        r#"(literal "/dev/zero")"#.to_owned(),
        r#"(literal "/dev/tty")"#.to_owned(),
        r#"(literal "/dev/ptmx")"#.to_owned(),
        r#"(literal "/dev/dtracehelper")"#.to_owned(),
        r#"(regex #"^/dev/ttys[0-9]+$")"#.to_owned(),
        r#"(regex #"^/dev/fd/[0-9]+$")"#.to_owned(),
    ];
    for name in ["DARWIN_USER_TEMP_DIR", "DARWIN_USER_CACHE_DIR"] {
        if let Ok(out) = Command::new("/usr/bin/getconf").arg(name).output()
            && let Ok(dir) = Path::new(String::from_utf8_lossy(&out.stdout).trim()).canonicalize()
        {
            rules.push(format!(r#"(subpath "{}")"#, dir.display()));
        }
    }
    rules
}

impl Limit {
    /// The Seatbelt profile. The last rule that matches wins, so writes are refused and then
    /// let through for the listed places. `tag` comes back in the log beside each refusal.
    pub fn profile(&self, tag: &str) -> String {
        let mut allowed = always();
        for dir in self.work.iter().chain(&self.extra) {
            // Seatbelt compares real paths, and a cache may not exist yet.
            let real = dir.canonicalize().unwrap_or_else(|_| dir.clone());
            allowed.push(format!(r#"(subpath "{}")"#, real.display()));
        }
        format!(
            "(version 1)\n(allow default)\n(deny file-write* (with message \"{tag}\"))\n(allow file-write*\n  {})\n",
            allowed.join("\n  ")
        )
    }
}

/// A write the limit stopped.
#[derive(Clone, Debug, PartialEq)]
pub struct Denial {
    pub process: String,
    pub operation: String,
    pub path: String,
}

pub struct Ran {
    pub exit: Option<i32>,
    pub output: String,
    pub denials: Vec<Denial>,
    pub ms: u128,
}

/// Runs commands and reads what the limit stopped from `log stream`.
pub struct Runner {
    log: Child,
    seen: Arc<Mutex<Vec<(String, Denial)>>>,
    session: String,
    next: AtomicU64,
}

impl Runner {
    pub fn start() -> Result<Self> {
        let session = format!("mayfly-s7-{}", std::process::id());
        let mut log = Command::new("/usr/bin/log")
            .args(["stream", "--style", "ndjson", "--predicate"])
            .arg(format!("eventMessage CONTAINS \"{session}-\""))
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("could not start log stream")?;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (sink, out) = (seen.clone(), log.stdout.take().unwrap());
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                let Ok(event) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if let Some(found) = parse(event["eventMessage"].as_str().unwrap_or("")) {
                    sink.lock().unwrap().push(found);
                }
            }
        });
        let runner = Self {
            log,
            seen,
            session,
            next: AtomicU64::new(1),
        };
        // The stream takes a moment to attach. It is ready once it reports a refusal we caused.
        let ready = Instant::now() + Duration::from_secs(8);
        loop {
            let tag = runner.tag();
            if runner.flush(&tag, Duration::from_millis(400)) {
                break;
            }
            anyhow::ensure!(Instant::now() < ready, "log stream never reported a refusal");
        }
        Ok(runner)
    }

    fn tag(&self) -> String {
        format!("{}-{}", self.session, self.next.fetch_add(1, Ordering::Relaxed))
    }

    /// Causes one refusal of our own and waits for it. The log is in order, so once it has
    /// arrived every refusal before it has arrived too. The file is one the user could create:
    /// a write the system would refuse anyway never reaches Seatbelt, and is not logged.
    fn flush(&self, tag: &str, wait: Duration) -> bool {
        let flush = format!("{tag}-flush");
        let marker = std::env::temp_dir().join(&flush);
        let profile = format!("(version 1)(allow default)(deny file-write* (with message \"{flush}\"))");
        let _ = Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &profile, "/usr/bin/touch"])
            .arg(&marker)
            .stderr(Stdio::null())
            .status();
        let until = Instant::now() + wait;
        loop {
            if self.seen.lock().unwrap().iter().any(|(of, _)| of == &flush) {
                return true;
            }
            if Instant::now() > until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Runs one shell line in `cwd`, under `limit` if there is one.
    pub fn run(&self, command: &str, cwd: &Path, limit: Option<&Limit>) -> Result<Ran> {
        let tag = self.tag();
        let began = Instant::now();
        let mut shell = match limit {
            Some(limit) => {
                let mut sandboxed = Command::new("/usr/bin/sandbox-exec");
                sandboxed.args(["-p", &limit.profile(&tag), "/bin/zsh", "-f", "-c", command]);
                sandboxed
            }
            None => {
                let mut plain = Command::new("/bin/zsh");
                plain.args(["-f", "-c", command]);
                plain
            }
        };
        let done = shell.current_dir(cwd).stdin(Stdio::null()).output()?;
        let ms = began.elapsed().as_millis();
        let mut denials = Vec::new();
        if limit.is_some() {
            self.flush(&tag, Duration::from_secs(3));
            for (of, denial) in self.seen.lock().unwrap().iter() {
                if of == &tag && !denials.contains(denial) {
                    denials.push(denial.clone());
                }
            }
        }
        Ok(Ran {
            exit: done.status.code(),
            output: format!(
                "{}{}",
                String::from_utf8_lossy(&done.stdout),
                String::from_utf8_lossy(&done.stderr)
            ),
            denials,
            ms,
        })
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        let _ = self.log.kill();
        let _ = self.log.wait();
    }
}

/// `Sandbox: bash(96766) deny(1) file-write-create /some/path`, then the tag on its own line.
fn parse(message: &str) -> Option<(String, Denial)> {
    let (first, tag) = message.split_once('\n')?;
    let rest = first.strip_prefix("Sandbox: ")?;
    let (who, rest) = rest.split_once(' ')?;
    let rest = rest.strip_prefix("deny(1) ")?;
    let (operation, path) = rest.split_once(' ')?;
    Some((
        tag.trim().to_owned(),
        Denial {
            process: who.split('(').next().unwrap_or(who).to_owned(),
            operation: operation.to_owned(),
            path: path.to_owned(),
        },
    ))
}

/// A path with the home folder written as `~`.
pub fn short(path: &str) -> String {
    match std::env::var("HOME") {
        Ok(home) if path.starts_with(&home) => format!("~{}", &path[home.len()..]),
        _ => path.to_owned(),
    }
}

/// Caches that tools keep outside a project. Not `~/.cargo/bin` or any folder of programs.
pub fn caches() -> Vec<PathBuf> {
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
    [
        "Library/Caches",
        ".cache",
        ".npm",
        ".cargo/registry",
        ".cargo/git",
        ".cargo/.package-cache",
        ".cargo/.package-cache-mutate",
        ".cargo/.global-cache",
        "go/pkg/mod",
    ]
    .iter()
    .map(|dir| home.join(dir))
    .collect()
}

/// The Git folders of the repository `work` belongs to, when they lie outside it: a project that
/// is a folder of a bigger repository, or a second checkout of one. Git cannot commit without.
pub fn git_dirs(work: &Path) -> Vec<PathBuf> {
    let Ok(out) = Command::new("git")
        .arg("-C")
        .arg(work)
        .args(["rev-parse", "--path-format=absolute", "--git-dir", "--git-common-dir"])
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    let inside = work.canonicalize().unwrap_or_else(|_| work.to_owned());
    let mut dirs: Vec<PathBuf> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute() && !dir.starts_with(&inside))
        .collect();
    dirs.dedup();
    dirs
}
