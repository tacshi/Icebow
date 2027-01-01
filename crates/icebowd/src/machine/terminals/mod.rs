mod asks;
mod dev_server;
pub(crate) mod job;
mod listening;
mod printed;
pub(crate) mod run;
mod whereabouts;

use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};

use anyhow::{Context, Result, anyhow};
use icebow_link::{PortProbe, probe_local_async};
use icebow_proto::{Bytes, Cells, DevServer, DeviceId, ProgramStatus, Ran, SessionId, Shell, TerminalId};
use portable_pty::{Child, ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use tokio::sync::{broadcast, oneshot};

pub(crate) use self::job::Tree;
use self::{
    asks::Asks,
    listening::{Listener, listening},
    printed::{printed, printed_tail},
    whereabouts::Whereabouts,
};

const KEPT: usize = 256 * 1024;
const CHUNK: usize = 16 * 1024;
const MOST: usize = 32;
const MOST_ENDED_RUNS: usize = 16;
const AGENT: &str = "Agent";
const DRAINS: Duration = Duration::from_secs(2);
const READ_DEFAULT_LINES: u32 = 200;
const READ_MAX_LINES: u32 = 2000;
const READ_MAX_CHARS: usize = 32 * 1024;

static TOUCH: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub(crate) enum Out {
    Data(Arc<[u8]>),
    /// Text the program copied, for the device the terminal is used from (`None`: this computer's
    /// own screen).
    Copied {
        text: Arc<str>,
        to: Option<DeviceId>,
    },
    Ended,
}

pub(crate) struct Watch {
    pub replay: Vec<u8>,
    pub heard: broadcast::Receiver<Out>,
}

#[derive(Default)]
struct Tail {
    bytes: VecDeque<u8>,
    cut: bool,
}

impl Tail {
    fn keep(&mut self, more: &[u8]) {
        self.bytes.extend(more);
        let over = self.bytes.len().saturating_sub(KEPT);
        if over > 0 {
            self.bytes.drain(..over);
            self.cut = true;
        }
    }

    fn replay(&self) -> Vec<u8> {
        let all: Vec<u8> = self.bytes.iter().copied().collect();
        match self.cut {
            true => all.iter().position(|byte| *byte == b'\n').map_or(all.clone(), |at| all[at + 1..].to_vec()),
            false => all,
        }
    }
}

struct Report {
    command: String,
    to: oneshot::Sender<Ran>,
}

impl Report {
    fn send(self, pty: &Pty, code: u32) {
        let (folder, rows) = {
            let shell = held(&pty.shell);
            (shell.folder.clone(), shell.rows)
        };
        let (shown, cut) = {
            let tail = held(&pty.tail);
            (tail.replay(), tail.cut)
        };
        let printed = printed(&shown, rows);
        let (cut, stopped) = (cut || printed.cut, pty.closed.load(Ordering::Relaxed));
        let ran = Ran { command: self.command, folder, code, printed: printed.text, cut, stopped };
        let _ = self.to.send(ran);
    }
}

struct Process {
    /// What goes to the program: what the person types and what the host answers, written in order
    /// by a thread of its own ([`type_into`]), so that nothing waits on a program that reads nothing.
    /// Gone once the process ends, which ends that thread.
    input: Mutex<Option<mpsc::Sender<Vec<u8>>>>,
    asks: Mutex<Asks>,
    /// Where the shell is, for one the person types in: a command stays listed under the folder it
    /// was run in.
    whereabouts: Option<Mutex<Whereabouts>>,
    /// The device the person typed into the terminal from last, or opened it from (`None`: this
    /// computer's own screen): what its programs copy goes there.
    used_from: Mutex<Option<DeviceId>>,
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    tree: Mutex<Option<Tree>>,
}

/// What came of what a program printed, besides showing it.
struct Heard {
    copied: Option<Out>,
    /// The status it went to (OSC 7501), `Some(None)` back to idle.
    program_status: Option<Option<ProgramStatus>>,
    /// The folder the shell went to.
    folder: Option<PathBuf>,
}

impl Process {
    /// Sends `data` to the program: false once it can take nothing more.
    fn write(&self, data: &[u8]) -> bool {
        held(&self.input).as_ref().is_some_and(|input| input.send(data.to_vec()).is_ok())
    }

    /// The program printed `data`: what it asked of its terminal there is answered, what it copied
    /// goes out for the device it is used from, and any OSC 7501 status shift or move to another
    /// folder is reported.
    fn heard(&self, data: &[u8]) -> Heard {
        let asked = held(&self.asks).heard(data);
        if !asked.answers.is_empty() {
            self.write(&asked.answers);
        }
        let copied = asked.copied.map(|text| Out::Copied { text: Arc::from(text), to: held(&self.used_from).clone() });
        let folder = self.whereabouts.as_ref().and_then(|whereabouts| held(whereabouts).moved(asked.folder));
        Heard { copied, program_status: asked.program_status, folder }
    }

    fn resize(&self, size: Cells) -> Result<()> {
        held(&self.asks).resize(size);
        if let Some(master) = held(&self.master).as_ref() {
            master.resize(size_of(size)).map_err(|why| anyhow!("the terminal could not be resized: {why}"))?;
        }
        Ok(())
    }

    fn end(&self) {
        let _ = held(&self.killer).kill();
        if let Some(tree) = held(&self.tree).take() {
            tree.end();
        }
        self.finish_io();
    }

    /// Whether `process` is the program or one that it started.
    fn runs(&self, process: u32) -> bool {
        held(&self.tree).as_ref().is_some_and(|tree| tree.has(process))
    }

    fn reaped(&self) {
        if let Some(tree) = held(&self.tree).take() {
            tree.end_after_reap();
        }
    }

    fn finish_io(&self) {
        held(&self.input).take();
        held(&self.master).take();
    }
}

struct Pty {
    shell: Mutex<Shell>,
    process: Option<Process>,
    pinned_port: Option<u16>,
    private: bool,
    tail: Mutex<Tail>,
    out: broadcast::Sender<Out>,
    closed: AtomicBool,
    touched: AtomicU64,
}

impl Pty {
    fn new(shell: Shell, process: Option<Process>) -> Arc<Self> {
        Self::with_privacy(shell, process, false)
    }

    fn with_privacy(shell: Shell, process: Option<Process>, private: bool) -> Arc<Self> {
        let pinned_port = shell.dev_server.as_ref().and_then(|s| s.port);
        Arc::new(Self {
            shell: Mutex::new(shell),
            process,
            pinned_port,
            private,
            tail: Mutex::new(Tail::default()),
            out: broadcast::channel(1024).0,
            closed: AtomicBool::new(false),
            touched: AtomicU64::new(TOUCH.fetch_add(1, Ordering::Relaxed)),
        })
    }

    fn touch(&self) {
        self.touched.store(TOUCH.fetch_add(1, Ordering::Relaxed), Ordering::Relaxed);
    }

    /// Shows what the program printed: whether that changed how the terminal is listed.
    fn show(&self, data: &[u8]) -> bool {
        self.touch();
        let mut changed = false;
        if let Some(heard) = self.process.as_ref().map(|process| process.heard(data)) {
            if let Some(copied) = heard.copied {
                let _ = self.out.send(copied);
            }
            let mut shell = held(&self.shell);
            if let Some(status) = heard.program_status
                && shell.program_status != status
            {
                shell.program_status = status;
                changed = true;
            }
            if let Some(folder) = heard.folder
                && Path::new(&shell.folder) != folder
            {
                shell.folder = folder.to_string_lossy().into_owned();
                changed = true;
            }
        }
        let mut tail = held(&self.tail);
        tail.keep(data);
        let _ = self.out.send(Out::Data(Arc::from(data)));
        changed
    }
}

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn size_of(cells: Cells) -> PtySize {
    PtySize { rows: cells.rows, cols: cells.cols, pixel_width: 0, pixel_height: 0 }
}

pub(crate) struct Terminals {
    all: Mutex<BTreeMap<TerminalId, Arc<Pty>>>,
    next: AtomicU64,
    listing: broadcast::Sender<Vec<Shell>>,
}

impl Default for Terminals {
    fn default() -> Self {
        Self { all: Mutex::new(BTreeMap::new()), next: AtomicU64::new(1), listing: broadcast::channel(16).0 }
    }
}

fn found(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|folder| folder.join(name)).find(|path| path.is_file())
}

fn program() -> (PathBuf, Vec<&'static str>) {
    if cfg!(windows) {
        let shell = found("pwsh.exe").unwrap_or_else(|| PathBuf::from("powershell.exe"));
        return (shell, vec!["-NoLogo"]);
    }
    let given = std::env::var_os("SHELL").map(PathBuf::from).filter(|shell| shell.is_file());
    let shell = given.or_else(|| ["/bin/zsh", "/bin/bash"].map(PathBuf::from).into_iter().find(|s| s.is_file()));
    (shell.unwrap_or_else(|| PathBuf::from("/bin/sh")), vec!["-l"])
}

fn only(command: &str) -> [String; 2] {
    if cfg!(windows) {
        let wide: Vec<u8> = command.encode_utf16().flat_map(u16::to_le_bytes).collect();
        return ["-EncodedCommand".to_owned(), Bytes(wide).base64()];
    }
    ["-c".to_owned(), command.to_owned()]
}

fn is_valid_env_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    let Some(first) = bytes.next() else { return false };
    (first.is_ascii_alphabetic() || first == b'_') && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// A program, its arguments and what is set for it, as one line of the shell a terminal runs.
pub(crate) fn line_of(argv: &[String], env: &std::collections::BTreeMap<String, String>) -> String {
    let valid_env = env.iter().filter(|(key, _)| is_valid_env_key(key));
    if cfg!(windows) {
        let quoted = |word: &str| format!("'{}'", word.replace('\'', "''"));
        let set = valid_env.map(|(key, value)| format!("$env:{key}={}; ", quoted(value)));
        let words = argv.iter().map(|word| quoted(word)).collect::<Vec<_>>().join(" ");
        return format!("{}& {words}", set.collect::<String>());
    }
    let plain = |word: &str| {
        !word.is_empty() && word.chars().all(|letter| letter.is_ascii_alphanumeric() || "-_./:=@%+,".contains(letter))
    };
    let quoted = |word: &str| if plain(word) { word.to_owned() } else { format!("'{}'", word.replace('\'', "'\\''")) };
    let set = valid_env.map(|(key, value)| format!("{key}={} ", quoted(value)));
    format!("{}{}", set.collect::<String>(), argv.iter().map(|word| quoted(word)).collect::<Vec<_>>().join(" "))
}

fn named(shell: &Path) -> String {
    shell.file_stem().map_or_else(|| "shell".to_owned(), |stem| stem.to_string_lossy().into_owned())
}

fn agent_of(session: &SessionId) -> TerminalId {
    TerminalId(format!("agent-{}", session.0))
}

const DEV_SERVER_SIZE: Cells = Cells { cols: 120, rows: 36 };
const DEV_SERVER_POLL: Duration = Duration::from_millis(200);
const DEV_SERVER_LETS_GO: Duration = Duration::from_secs(1);
const REPLACED_LETS_GO: Duration = Duration::from_secs(10);
const DEV_SERVER_OUTPUT_LINES: usize = 80;
const DEV_SERVER_OUTPUT_CHARS: usize = 8 * 1024;

/// Waits until nothing listens on `port`, but no longer than `patience`.
async fn let_go(port: u16, patience: Duration) {
    let until = tokio::time::Instant::now() + patience;
    while probe_local_async(port).await == PortProbe::Open && tokio::time::Instant::now() < until {
        tokio::time::sleep(DEV_SERVER_POLL).await;
    }
}

pub(crate) struct DevServerStarted {
    pub shell: Shell,
    pub ready: bool,
    pub output: String,
    pub output_cut: bool,
}

enum LaunchMode {
    Interactive,
    Run(Report),
    SignIn(Report),
    DevServer { command: String, server: DevServer },
}

/// Whether `shell` may be listed or read by an agent running inside `session`.
///
/// Interactive Stage shells (`!agent`, no `command`, no `dev_server`) are host-scoped in Icebow's
/// Right Stage and stay open across sessions, so any session on the host can inspect them.
/// Session-scoped terminals (agent logs, dev servers, and one-shot `Call::Run` commands) remain
/// isolated to their owning session, and unowned runs such as agent sign-in terminals (`session:
/// None` with `command: Some(...)`) are never exposed to sessions.
pub(crate) fn visible_to_session(shell: &Shell, session: &SessionId) -> bool {
    shell.session.as_ref() == Some(session) || is_interactive_stage_shell(shell)
}

fn is_interactive_stage_shell(shell: &Shell) -> bool {
    !shell.agent && shell.command.is_none() && shell.dev_server.is_none()
}

fn describe_shell(shell: &Shell) -> String {
    let label = match (&shell.dev_server, shell.command.as_deref()) {
        (Some(server), cmd) => server.display_name(cmd).to_owned(),
        (None, Some(cmd)) if !cmd.trim().is_empty() => cmd.trim().lines().next().unwrap_or(cmd).to_owned(),
        _ => shell.title.clone(),
    };
    let status = match shell.ended {
        None => "running".to_owned(),
        Some(code) => format!("ended, exit {code}"),
    };
    let mut parts = vec![label];
    if let Some(server) = &shell.dev_server {
        match server.preview_url() {
            Some(url) => parts.push(format!("dev server {url}")),
            None => parts.push("dev server".to_owned()),
        }
    }
    let folder = shell.folder.trim();
    if !folder.is_empty() {
        parts.push(folder.to_owned());
    }
    parts.push(status);
    if let Some(ps) = &shell.program_status {
        let mut text = ps.state.clone();
        if let Some(kind) = ps.kind.as_deref() {
            text.push_str(&format!(" ({kind})"));
        }
        if let Some(detail) = ps.detail.as_deref() {
            text.push_str(&format!(": {detail}"));
        }
        parts.push(text);
    }
    parts.join(", ")
}

impl Terminals {
    pub(crate) fn listen(&self) -> broadcast::Receiver<Vec<Shell>> {
        self.listing.subscribe()
    }

    pub(crate) fn list(&self) -> Vec<Shell> {
        held(&self.all).values().map(|pty| held(&pty.shell).clone()).collect()
    }

    fn told(&self) {
        let _ = self.listing.send(self.list());
    }

    fn pty(&self, id: &TerminalId) -> Option<Arc<Pty>> {
        held(&self.all).get(id).cloned()
    }

    pub(crate) fn open(self: &Arc<Self>, folder: &Path, session: Option<SessionId>, size: Cells) -> Result<Shell> {
        self.start(folder, session, size, LaunchMode::Interactive)
    }

    pub(crate) fn run(
        self: &Arc<Self>,
        folder: &Path,
        session: Option<SessionId>,
        size: Cells,
        command: &str,
    ) -> Result<(Shell, oneshot::Receiver<Ran>)> {
        let (to, ran) = oneshot::channel();
        let shell = self.start(folder, session, size, LaunchMode::Run(Report { command: command.to_owned(), to }))?;
        Ok((shell, ran))
    }

    /// Runs a private host-level command (such as an agent OAuth sign-in flow) whose terminal
    /// must never be listed or read by agent sessions.
    pub(crate) fn run_private(
        self: &Arc<Self>,
        folder: &Path,
        size: Cells,
        command: &str,
    ) -> Result<(Shell, oneshot::Receiver<Ran>)> {
        let (to, ran) = oneshot::channel();
        let shell = self.start(folder, None, size, LaunchMode::SignIn(Report { command: command.to_owned(), to }))?;
        Ok((shell, ran))
    }

    /// Starts a session-scoped dev server inside a managed terminal, waiting up to `wait_secs`
    /// for it to become ready (detected/probed loopback port >= 1024, `ready_pattern`, or early exit).
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn start_dev_server(
        self: &Arc<Self>,
        session: SessionId,
        folder: PathBuf,
        command: String,
        name: Option<String>,
        port: Option<u16>,
        ready_pattern: Option<String>,
        wait_secs: u64,
    ) -> Result<DevServerStarted> {
        let name = name.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty());
        let ready_pattern = ready_pattern.map(|p| p.trim().to_owned()).filter(|p| !p.is_empty());

        // If this session already has a dev server with the same name, replace it cleanly.
        let replaced = name.as_deref().map(|named| self.stop_dev_servers(&session, Some(named)));
        let replaced = replaced.and_then(Result::ok).unwrap_or_default();
        let left = replaced.iter().find_map(|shell| shell.dev_server.as_ref()?.port);
        if let Some(port) = left {
            let_go(port, REPLACED_LETS_GO).await;
        }
        if let Some(port) = port.filter(|port| left != Some(*port)) {
            let_go(port, DEV_SERVER_LETS_GO).await;
        }
        let before = listening().await;

        let initial_url = port.map(|p| format!("http://localhost:{p}"));
        let server = DevServer { name, port, url: initial_url };
        let terminals = self.clone();
        let start_command = command.clone();
        let shell = tokio::task::spawn_blocking(move || {
            terminals.start(
                &folder,
                Some(session),
                DEV_SERVER_SIZE,
                LaunchMode::DevServer { command: start_command, server },
            )
        })
        .await??;

        let id = shell.id.clone();
        let mut watch = self.watch(&id)?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(wait_secs.min(60));
        let mut ready = false;

        loop {
            let (current_shell, output, output_cut) = self.snapshot_dev_server(&id)?;
            if current_shell.ended.is_some() {
                return Ok(DevServerStarted { shell: current_shell, ready: false, output, output_cut });
            }

            let updated_shell = self.sync_detected_url(&id, &output).unwrap_or(current_shell);
            let pattern_matched = ready_pattern
                .as_ref()
                .is_some_and(|pat| output.to_ascii_lowercase().contains(&pat.to_ascii_lowercase()));

            if pattern_matched {
                ready = true;
                return Ok(DevServerStarted { shell: updated_shell, ready, output, output_cut });
            }
            if ready_pattern.is_none()
                && let Some(listening_port) = updated_shell.dev_server.as_ref().and_then(|s| s.port)
                && listening_port >= 1024
                && probe_local_async(listening_port).await == PortProbe::Open
                && self.may_serve(&id, listening_port, before.as_ref()).await
            {
                ready = true;
                return Ok(DevServerStarted { shell: updated_shell, ready, output, output_cut });
            }

            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Ok(DevServerStarted { shell: updated_shell, ready, output, output_cut });
            }
            let step = (deadline - now).min(DEV_SERVER_POLL);
            tokio::select! {
                heard = watch.heard.recv() => {
                    match heard {
                        Ok(Out::Ended) | Err(broadcast::error::RecvError::Closed) => {
                            let (final_shell, final_output, final_cut) = self.snapshot_dev_server(&id)?;
                            return Ok(DevServerStarted {
                                shell: final_shell,
                                ready: false,
                                output: final_output,
                                output_cut: final_cut,
                            });
                        }
                        Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    }
                }
                () = tokio::time::sleep(step) => {}
            }
        }
    }

    /// Whether it may be the dev server `id` that listens on `port`: a program does that did not
    /// `before` that was started, and that no other terminal runs.
    async fn may_serve(&self, id: &TerminalId, port: u16, before: Option<&HashSet<Listener>>) -> bool {
        // Where the system does not tell, what the dev server prints has to do.
        let (Some(before), Some(now)) = (before, listening().await) else { return true };
        let others: Vec<Arc<Pty>> =
            held(&self.all).iter().filter(|(other, _)| *other != id).map(|(_, pty)| pty.clone()).collect();
        let runs = |pty: &Arc<Pty>, process| pty.process.as_ref().is_some_and(|program| program.runs(process));
        let mut came = now.difference(before).filter(|listener| listener.port == port);
        came.any(|listener| !others.iter().any(|pty| runs(pty, listener.process)))
    }

    fn snapshot_dev_server(&self, id: &TerminalId) -> Result<(Shell, String, bool)> {
        let pty = self.pty(id).ok_or_else(|| anyhow!("That terminal is closed."))?;
        let shell = held(&pty.shell).clone();
        let (shown, cut) = {
            let tail = held(&pty.tail);
            (tail.replay(), tail.cut)
        };
        let rendered = printed_tail(&shown, shell.rows, DEV_SERVER_OUTPUT_LINES, DEV_SERVER_OUTPUT_CHARS);
        Ok((shell, rendered.text, cut || rendered.cut))
    }

    fn sync_detected_url(&self, id: &TerminalId, text: &str) -> Option<Shell> {
        let (port, url) = dev_server::detect_loopback_url(text)?;
        let pty = self.pty(id)?;
        if let Some(want) = pty.pinned_port
            && port != want
            && !dev_server::has_explicit_loopback_url(text, port)
        {
            return Some(held(&pty.shell).clone());
        }
        let (changed, updated) = {
            let mut shell = held(&pty.shell);
            let Some(server) = shell.dev_server.as_mut() else { return Some(shell.clone()) };
            let changed = server.port != Some(port) || server.url.as_deref() != Some(url.as_str());
            if changed {
                server.port = Some(port);
                server.url = Some(url);
            }
            (changed, shell.clone())
        };
        if changed {
            self.told();
        }
        Some(updated)
    }

    /// Stops one dev server (matching `target` by terminal id or name) or all dev servers belonging
    /// to `session`.
    pub(crate) fn stop_dev_servers(&self, session: &SessionId, target: Option<&str>) -> Result<Vec<Shell>> {
        let target = target.map(str::trim).filter(|t| !t.is_empty());
        let matched_ids: Vec<TerminalId> = {
            let all = held(&self.all);
            all.iter()
                .filter_map(|(id, pty)| {
                    let shell = held(&pty.shell);
                    let server = shell.dev_server.as_ref()?;
                    if shell.session.as_ref() != Some(session) {
                        return None;
                    }
                    let matches = match target {
                        None => true,
                        Some(want) => {
                            id.0 == want || server.name.as_deref().is_some_and(|name| name.eq_ignore_ascii_case(want))
                        }
                    };
                    matches.then(|| id.clone())
                })
                .collect()
        };
        if matched_ids.is_empty() {
            if let Some(want) = target {
                let known: Vec<String> = held(&self.all)
                    .values()
                    .filter_map(|pty| {
                        let shell = held(&pty.shell);
                        let server = shell.dev_server.as_ref()?;
                        (shell.session.as_ref() == Some(session))
                            .then(|| format!("{} ({})", shell.id.0, server.display_name(shell.command.as_deref())))
                    })
                    .collect();
                if known.is_empty() {
                    return Err(anyhow!("No dev servers are running for this session."));
                }
                return Err(anyhow!(
                    "No dev server matching `{want}` in this session. Active dev servers: {}",
                    known.join(", ")
                ));
            }
            return Ok(Vec::new());
        }

        let mut stopped = Vec::with_capacity(matched_ids.len());
        let removed: Vec<Arc<Pty>> = {
            let mut all = held(&self.all);
            matched_ids.iter().filter_map(|id| all.remove(id)).collect()
        };
        for pty in removed {
            pty.closed.store(true, Ordering::Relaxed);
            if let Some(process) = &pty.process {
                process.end();
            }
            stopped.push(held(&pty.shell).clone());
        }
        if !stopped.is_empty() {
            self.told();
        }
        Ok(stopped)
    }

    fn start(
        self: &Arc<Self>,
        folder: &Path,
        session: Option<SessionId>,
        size: Cells,
        mode: LaunchMode,
    ) -> Result<Shell> {
        let shells =
            held(&self.all).values().filter(|pty| pty.process.is_some() && held(&pty.shell).ended.is_none()).count();
        if shells >= MOST {
            return Err(anyhow!("This host has {MOST} terminals open already. Close one first."));
        }
        let size = if size.usable() { size } else { Cells { cols: 80, rows: 24 } };
        let pair = native_pty_system().openpty(size_of(size)).map_err(|why| anyhow!("no terminal: {why}"))?;
        let (shell, given) = program();
        let mut command = CommandBuilder::new(&shell);
        command.args(given);
        let (command_text, dev_server, report, keep_on_exit, private) = match mode {
            LaunchMode::Interactive => {
                command.args(whereabouts::arguments());
                (None, None, None, false, false)
            }
            LaunchMode::Run(report) => {
                command.args(only(&report.command));
                (Some(report.command.clone()), None, Some(report), true, false)
            }
            LaunchMode::SignIn(report) => {
                command.args(only(&report.command));
                (Some(report.command.clone()), None, Some(report), true, true)
            }
            LaunchMode::DevServer { command: cmd, server } => {
                command.args(only(&cmd));
                (Some(cmd), Some(server), None, true, false)
            }
        };
        command.cwd(folder);
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        command.env("TERM_PROGRAM", "Icebow");
        let child =
            pair.slave.spawn_command(command).map_err(|why| anyhow!("{} could not start: {why}", shell.display()))?;
        drop(pair.slave);
        let reader = pair.master.try_clone_reader().map_err(|why| anyhow!("no terminal output: {why}"))?;
        let writer = pair.master.take_writer().map_err(|why| anyhow!("no terminal input: {why}"))?;
        let id = TerminalId(format!("t{}", self.next.fetch_add(1, Ordering::Relaxed)));
        let (input, typed) = mpsc::channel();
        std::thread::Builder::new()
            .name(format!("terminal {} input", id.0))
            .spawn(move || type_into(writer, &typed))
            .context("could not type into the terminal")?;
        let title =
            dev_server.as_ref().and_then(|s| s.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| named(&shell));
        let listed = Shell {
            id: id.clone(),
            title,
            folder: folder.to_string_lossy().into_owned(),
            session,
            ended: None,
            cols: size.cols,
            rows: size.rows,
            agent: false,
            command: command_text,
            dev_server,
            program_status: None,
        };
        let whereabouts =
            is_interactive_stage_shell(&listed).then(|| Mutex::new(Whereabouts::new(child.process_id(), folder)));
        let process = Process {
            input: Mutex::new(Some(input)),
            asks: Mutex::new(Asks::new(size)),
            whereabouts,
            used_from: Mutex::new(None),
            master: Mutex::new(Some(pair.master)),
            killer: Mutex::new(child.clone_killer()),
            tree: Mutex::new(Tree::of(child.process_id())),
        };
        let pty = Pty::with_privacy(listed.clone(), Some(process), private);
        held(&self.all).insert(id.clone(), pty.clone());
        let reading = pty.clone();
        let reader_terminals = self.clone();
        let (read_all, drained) = mpsc::channel::<()>();
        std::thread::Builder::new()
            .name(format!("terminal {} output", id.0))
            .spawn(move || {
                read(reader, &reading, &reader_terminals);
                drop(read_all);
            })
            .context("could not read the terminal")?;
        let terminals = self.clone();
        std::thread::Builder::new()
            .name(format!("terminal {} exit", id.0))
            .spawn(move || terminals.wait(child, &pty, &drained, report, keep_on_exit))
            .context("could not watch the terminal")?;
        self.told();
        Ok(listed)
    }

    /// Waits for the shell to end. A command that was run (or an unexpectedly exited dev server)
    /// stays to show how it ended; a shell of the person's own goes once it exits, as with `exit`.
    fn wait(
        &self,
        mut child: Box<dyn Child + Send + Sync>,
        pty: &Pty,
        drained: &mpsc::Receiver<()>,
        report: Option<Report>,
        keep_on_exit: bool,
    ) {
        let code = child.wait().map_or(1, |status| status.exit_code());
        if let Some(process) = &pty.process {
            process.reaped();
        }
        let _ = drained.recv_timeout(DRAINS);
        if let Some(process) = &pty.process {
            process.finish_io();
        }
        let id = {
            let mut shell = held(&pty.shell);
            shell.ended = Some(code);
            if shell.program_status.as_ref().is_some_and(|ps| matches!(ps.state.as_str(), "working" | "blocked")) {
                shell.program_status = None;
            }
            shell.id.clone()
        };
        if let Some(report) = report {
            report.send(pty, code);
        }
        if keep_on_exit && !pty.closed.load(Ordering::Relaxed) {
            let mut all = held(&self.all);
            let mut ended_runs: Vec<(u64, TerminalId)> = all
                .iter()
                .filter_map(|(tid, entry)| {
                    let shell = held(&entry.shell);
                    (shell.command.is_some() && shell.ended.is_some())
                        .then_some((entry.touched.load(Ordering::Relaxed), tid.clone()))
                })
                .collect();
            if ended_runs.len() > MOST_ENDED_RUNS {
                ended_runs.sort_by_key(|(touched, _)| *touched);
                let to_drop = ended_runs.len() - MOST_ENDED_RUNS;
                for (_, old_id) in ended_runs.into_iter().take(to_drop) {
                    all.remove(&old_id);
                }
            }
        } else {
            drop(held(&self.all).remove(&id));
        }
        let _ = pty.out.send(Out::Ended);
        self.told();
    }

    pub(crate) fn agent_ran(&self, session: &SessionId, folder: &Path, shown: &str) {
        let id = agent_of(session);
        let (pty, new) = {
            let mut all = held(&self.all);
            let new = !all.contains_key(&id);
            let pty = all.entry(id.clone()).or_insert_with(|| {
                Pty::new(
                    Shell {
                        id: id.clone(),
                        title: AGENT.to_owned(),
                        folder: folder.to_string_lossy().into_owned(),
                        session: Some(session.clone()),
                        ended: None,
                        cols: 0,
                        rows: 0,
                        agent: true,
                        command: None,
                        dev_server: None,
                        program_status: None,
                    },
                    None,
                )
            });
            (pty.clone(), new)
        };
        let changed = pty.show(shown.as_bytes());
        if new || changed {
            self.told();
        }
    }

    pub(crate) fn forget(&self, session: &SessionId) {
        let mut changed = false;
        let removed_servers: Vec<Arc<Pty>> = {
            let mut all = held(&self.all);
            if all.remove(&agent_of(session)).is_some() {
                changed = true;
            }
            let server_ids: Vec<TerminalId> = all
                .iter()
                .filter_map(|(id, pty)| {
                    let shell = held(&pty.shell);
                    (shell.session.as_ref() == Some(session) && shell.dev_server.is_some()).then(|| id.clone())
                })
                .collect();
            server_ids.into_iter().filter_map(|id| all.remove(&id)).collect()
        };
        for pty in removed_servers {
            changed = true;
            pty.closed.store(true, Ordering::Relaxed);
            if let Some(process) = &pty.process {
                process.end();
            }
        }
        if changed {
            self.told();
        }
    }

    pub(crate) fn watch(&self, id: &TerminalId) -> Result<Watch> {
        let pty = self.pty(id).ok_or_else(|| anyhow!("That terminal is closed."))?;
        let tail = held(&pty.tail);
        Ok(Watch { replay: tail.replay(), heard: pty.out.subscribe() })
    }

    /// What the person at `from` (`None`: this computer's own screen) typed into terminal `id`.
    /// Typing after the terminal closes is ignored: the person is already looking at it go.
    pub(crate) fn input(&self, id: &TerminalId, data: &[u8], from: Option<&DeviceId>) -> Result<()> {
        let Some(pty) = self.pty(id) else { return Ok(()) };
        let Some(process) = &pty.process else {
            return Err(anyhow!("This terminal shows what the agent ran. Type in a shell of your own."));
        };
        if held(&pty.shell).ended.is_some() || !process.write(data) {
            return Err(anyhow!("That shell has ended."));
        }
        *held(&process.used_from) = from.cloned();
        pty.touch();
        Ok(())
    }

    /// Terminal `id` was opened from `device` (`None`: this computer's own screen): what its
    /// programs copy goes there until someone types into it.
    pub(crate) fn opened_from(&self, id: &TerminalId, device: Option<&DeviceId>) -> Result<()> {
        let Some(pty) = self.pty(id) else { return Ok(()) };
        if let Some(process) = &pty.process {
            *held(&process.used_from) = device.cloned();
        }
        pty.touch();
        Ok(())
    }

    /// Reads recent plain-text output from an open terminal (ANSI stripped). When `id` is omitted,
    /// prefers the most recently active non-agent shell for `session`, then any non-agent shell.
    pub(crate) fn read(
        &self,
        session: Option<&SessionId>,
        id: Option<&TerminalId>,
        tail_lines: Option<u32>,
    ) -> Result<String> {
        let max_lines = tail_lines.unwrap_or(READ_DEFAULT_LINES).clamp(1, READ_MAX_LINES) as usize;
        let entries: Vec<(Arc<Pty>, Shell, u64)> = held(&self.all)
            .values()
            .filter_map(|pty| {
                let shell = held(&pty.shell).clone();
                if let Some(s) = session
                    && (pty.private || !visible_to_session(&shell, s))
                {
                    return None;
                }
                Some((pty.clone(), shell, pty.touched.load(Ordering::Relaxed)))
            })
            .collect();
        if entries.is_empty() {
            return Ok(if session.is_some() {
                "No terminals are open for this session.".to_owned()
            } else {
                "No terminals are open on this computer.".to_owned()
            });
        }
        let chosen = match id {
            Some(target) => entries.iter().find(|(_, shell, _)| shell.id == *target).ok_or_else(|| {
                let open = entries
                    .iter()
                    .map(|(_, s, _)| format!("{} ({})", s.id.0, describe_shell(s)))
                    .collect::<Vec<_>>()
                    .join(", ");
                anyhow!("No open terminal with id `{}`. Open terminals: {open}", target.0)
            })?,
            None => {
                let mut candidates: Vec<&(Arc<Pty>, Shell, u64)> = entries.iter().collect();
                candidates.sort_by_key(|(_, shell, touched)| {
                    let is_user = !shell.agent;
                    let matches_session = is_user && session.is_some() && shell.session.as_ref() == session;
                    let running = shell.ended.is_none();
                    (is_user, running, matches_session, *touched)
                });
                *candidates.last().expect("candidates is non-empty")
            }
        };
        let (pty, shell, _) = chosen;
        let (shown, cut) = {
            let tail = held(&pty.tail);
            (tail.replay(), tail.cut)
        };
        let rendered = printed_tail(&shown, shell.rows, max_lines, READ_MAX_CHARS);
        let mut out = format!("Terminal {} ({})", shell.id.0, describe_shell(shell));
        if cut || rendered.cut {
            out.push_str(&format!("\n(showing the last {} lines; earlier output truncated)", max_lines));
        }
        if rendered.text.is_empty() {
            out.push_str("\n\n(no output yet)");
        } else {
            out.push_str("\n\n");
            out.push_str(&rendered.text);
        }
        if id.is_none() {
            let others: Vec<String> = entries
                .iter()
                .filter(|(_, other, _)| other.id != shell.id && !other.agent)
                .map(|(_, other, _)| format!("{} ({})", other.id.0, describe_shell(other)))
                .collect();
            if !others.is_empty() {
                out.push_str(&format!("\n\nOther open terminals: {}", others.join(", ")));
            }
        }
        Ok(out)
    }

    pub(crate) fn resize(&self, id: &TerminalId, size: Cells) -> Result<()> {
        let Some(pty) = self.pty(id) else { return Ok(()) };
        if !size.usable() {
            return Ok(());
        }
        {
            let mut shell = held(&pty.shell);
            if (shell.cols, shell.rows) == (size.cols, size.rows) {
                return Ok(());
            }
            (shell.cols, shell.rows) = (size.cols, size.rows);
        }
        match &pty.process {
            Some(process) => process.resize(size),
            None => Ok(()),
        }
    }

    pub(crate) fn close(&self, id: &TerminalId) -> Result<()> {
        let Some(pty) = held(&self.all).remove(id) else { return Ok(()) };
        pty.closed.store(true, Ordering::Relaxed);
        if let Some(process) = &pty.process {
            process.end();
        }
        self.told();
        Ok(())
    }
}

impl Drop for Terminals {
    fn drop(&mut self) {
        for process in held(&self.all).values().filter_map(|pty| pty.process.as_ref()) {
            process.end();
        }
    }
}

fn read(mut reader: Box<dyn Read + Send>, pty: &Pty, terminals: &Terminals) {
    let mut chunk = vec![0_u8; CHUNK];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                #[cfg(windows)]
                let compacted = {
                    let rows = held(&pty.shell).rows;
                    icebow_proto::compact_viewport_repaints(&chunk[..n], rows)
                };
                #[cfg(windows)]
                let bytes: &[u8] = compacted.as_ref();
                #[cfg(not(windows))]
                let bytes = &chunk[..n];
                if pty.show(bytes) {
                    terminals.told();
                }
                let maybe_url_hint = bytes.contains(&b':') || bytes.windows(4).any(|w| w.eq_ignore_ascii_case(b"port"));
                if maybe_url_hint {
                    let (is_dev, rows, id) = {
                        let shell = held(&pty.shell);
                        (shell.dev_server.is_some(), shell.rows, shell.id.clone())
                    };
                    if is_dev {
                        let shown = held(&pty.tail).replay();
                        let rendered = printed_tail(&shown, rows, 40, 4 * 1024);
                        let _ = terminals.sync_detected_url(&id, &rendered.text);
                    }
                }
            }
        }
    }
}

/// Writes what goes to the program as it comes, until the terminal goes or stops taking it.
fn type_into(mut writer: Box<dyn Write + Send>, typed: &mpsc::Receiver<Vec<u8>>) {
    while let Ok(data) = typed.recv() {
        if writer.write_all(&data).and_then(|()| writer.flush()).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn a_tail_keeps_the_latest_output_from_a_whole_line() {
        let mut tail = Tail::default();
        tail.keep(b"first\nsecond\n");
        assert_eq!(tail.replay(), b"first\nsecond\n");
        let mut long = Tail::default();
        long.keep(&vec![b'x'; KEPT]);
        long.keep(b"\nlast line\n");
        assert_eq!(long.replay(), b"last line\n");
    }

    fn heard_until(watch: &mut Watch, wanted: &str) -> String {
        let mut said = String::from_utf8_lossy(&watch.replay).into_owned();
        let until = Instant::now() + Duration::from_secs(20);
        while !said.contains(wanted) && Instant::now() < until {
            match watch.heard.try_recv() {
                Ok(Out::Data(data)) => said.push_str(&String::from_utf8_lossy(&data)),
                Ok(Out::Copied { .. }) => {}
                Ok(Out::Ended) => break,
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        said
    }

    fn copied_within(watch: &mut Watch) -> Option<(Arc<str>, Option<DeviceId>)> {
        let until = Instant::now() + Duration::from_secs(20);
        while Instant::now() < until {
            match watch.heard.try_recv() {
                Ok(Out::Copied { text, to }) => return Some((text, to)),
                Ok(_) | Err(broadcast::error::TryRecvError::Lagged(_)) => {}
                Err(broadcast::error::TryRecvError::Empty) => std::thread::sleep(Duration::from_millis(20)),
                Err(broadcast::error::TryRecvError::Closed) => return None,
            }
        }
        None
    }

    fn ran_within(mut ran: oneshot::Receiver<Ran>) -> Ran {
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            match ran.try_recv() {
                Ok(ran) => return ran,
                Err(oneshot::error::TryRecvError::Empty) if Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(why) => panic!("the command never said how it ended: {why:?}"),
            }
        }
    }

    const SIZE: Cells = Cells { cols: 100, rows: 30 };

    #[test]
    fn a_command_runs_unwatched_in_its_folder_and_says_how_it_ended_and_what_it_printed() {
        let terminals = Arc::new(Terminals::default());
        let folder = std::env::temp_dir();
        let failing = if cfg!(windows) {
            "Write-Output icebow-$(6*7); Write-Output (Split-Path -Leaf (Get-Location)); exit 3"
        } else {
            "echo icebow-$((6*7)); basename \"$PWD\"; exit 3"
        };
        let (shell, ran) = terminals.run(&folder, Some(SessionId("w7".into())), SIZE, failing).unwrap();
        assert_eq!(shell.command.as_deref(), Some(failing));
        assert_eq!(shell.session, Some(SessionId("w7".into())));
        let ran = ran_within(ran);
        assert_eq!((ran.code, ran.stopped, ran.cut), (3, false, false));
        let leaf = folder.file_name().unwrap().to_string_lossy();
        assert!(ran.printed.ends_with(&format!("icebow-42\n{leaf}")), "{:?}", ran.printed);
        assert_eq!(ran.folder, folder.to_string_lossy());
        assert_eq!(terminals.list()[0].ended, Some(3));
    }

    #[test]
    #[cfg(unix)]
    fn a_program_runs_in_the_shell_with_its_words_as_they_are_and_what_is_set_for_it() {
        let terminals = Arc::new(Terminals::default());
        let argv = ["printf", "[%s]", "a b", "it's", "$HOME", "--login"].map(str::to_owned);
        let env = std::collections::BTreeMap::from([("NO_BROWSER".to_owned(), "1".to_owned())]);
        let line = line_of(&argv, &env);
        assert_eq!(line, "NO_BROWSER=1 printf '[%s]' 'a b' 'it'\\''s' '$HOME' --login");
        let (shell, ran) = terminals.run(&std::env::temp_dir(), None, SIZE, &line).unwrap();
        assert_eq!(shell.session, None, "a sign-in belongs to no session");
        let ran = ran.blocking_recv().unwrap();
        assert_eq!(ran.code, 0);
        assert!(ran.printed.contains("[a b][it's][$HOME][--login]"), "{}", ran.printed);
    }

    #[test]
    #[cfg(unix)]
    fn what_a_program_asks_of_its_terminal_is_answered_by_the_host_with_no_device_showing_it() {
        let terminals = Arc::new(Terminals::default());
        // It reads the answer raw, as a program asking does, and prints it readably.
        let asks = "stty raw -echo; printf '\\033[c'; answer=$(head -c 9 | od -An -c | tr -d ' \\n'); \
                    stty sane; echo \"answer $answer\"";
        let (_, ran) = terminals.run(&std::env::temp_dir(), None, SIZE, asks).unwrap();
        let ran = ran_within(ran);
        assert!(ran.printed.contains("answer 033[?62;22c"), "{:?}", ran.printed);
    }

    #[test]
    fn what_a_program_copies_goes_to_the_device_that_opened_its_terminal_or_typed_into_it_last() {
        let terminals = Arc::new(Terminals::default());
        let (ipad, mac) = (DeviceId("ipad".into()), DeviceId("mac".into()));
        // OSC 52 copies: "hi", a moment after a command opened from the iPad starts; "there", typed
        // from the Mac into a shell opened from the iPad.
        let copy = |base64: &str| match cfg!(windows) {
            true => format!("Start-Sleep 1; [Console]::Write([char]27 + ']52;c;{base64}' + [char]7)"),
            false => format!("sleep 1; printf '\\033]52;c;{base64}\\007'"),
        };
        let (command, _) = terminals.run(&std::env::temp_dir(), None, SIZE, &copy("aGk=")).unwrap();
        terminals.opened_from(&command.id, Some(&ipad)).unwrap();
        let mut watch = terminals.watch(&command.id).unwrap();
        assert_eq!(copied_within(&mut watch), Some((Arc::from("hi"), Some(ipad.clone()))));
        let shell = terminals.open(&std::env::temp_dir(), None, SIZE).unwrap();
        terminals.opened_from(&shell.id, Some(&ipad)).unwrap();
        let mut watch = terminals.watch(&shell.id).unwrap();
        terminals.input(&shell.id, format!("{}\r", copy("dGhlcmU=")).as_bytes(), Some(&mac)).unwrap();
        assert_eq!(copied_within(&mut watch), Some((Arc::from("there"), Some(mac))));
        terminals.close(&shell.id).unwrap();
    }

    #[test]
    fn a_command_closed_before_it_ends_says_it_was_stopped() {
        let terminals = Arc::new(Terminals::default());
        let waits = if cfg!(windows) { "Write-Output waiting; Start-Sleep 60" } else { "echo waiting; sleep 60" };
        let (shell, ran) = terminals.run(&std::env::temp_dir(), Some(SessionId("w7".into())), SIZE, waits).unwrap();
        let mut watch = terminals.watch(&shell.id).unwrap();
        assert!(heard_until(&mut watch, "waiting").contains("waiting"));
        terminals.close(&shell.id).unwrap();
        let ran = ran_within(ran);
        assert!(ran.stopped);
        let cleaned = ran.printed.trim_end().trim_end_matches("^D").trim_end();
        assert!(cleaned.ends_with("waiting"), "{:?}", ran.printed);
    }

    #[test]
    fn a_shell_runs_in_its_folder_and_answers_what_is_typed() {
        let terminals = Arc::new(Terminals::default());
        let folder = std::env::temp_dir();
        let shell = terminals.open(&folder, None, Cells { cols: 100, rows: 30 }).unwrap();
        assert_eq!(terminals.list(), std::slice::from_ref(&shell));
        let mut watch = terminals.watch(&shell.id).unwrap();
        terminals.input(&shell.id, b"echo icebow-$((6*7))\r", None).unwrap();
        let said = heard_until(&mut watch, "icebow-42");
        assert!(said.contains("icebow-42"), "{said}");
        terminals.resize(&shell.id, Cells { cols: 120, rows: 40 }).unwrap();
        assert_eq!((terminals.list()[0].cols, terminals.list()[0].rows), (120, 40));
        let replay = terminals.watch(&shell.id).unwrap().replay;
        assert!(String::from_utf8_lossy(&replay).contains("icebow-42"));
        terminals.close(&shell.id).unwrap();
        assert!(terminals.list().is_empty());
        assert!(terminals.input(&shell.id, b"x", None).is_ok(), "typing into a closed terminal is ignored");
    }

    /// A folder of the test's own, gone with it however it ends.
    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_shell_is_listed_under_the_folder_it_goes_to_and_every_device_hears_of_it() {
        let scratch = Scratch(std::env::temp_dir().join(format!("icebow-cd-{}", std::process::id())));
        let project = scratch.0.join("project");
        std::fs::create_dir_all(project.join("sub folder")).unwrap();
        // A project opened by a link keeps the link's name.
        #[cfg(unix)]
        let project = {
            let link = scratch.0.join("link");
            std::os::unix::fs::symlink(&project, &link).unwrap();
            link
        };
        let terminals = Arc::new(Terminals::default());
        let shell = terminals.open(&project, None, SIZE).unwrap();
        let mut listing = terminals.listen();
        // The whole path, as the person's profile may have gone elsewhere first.
        let within = format!("cd '{}'\r", project.join("sub folder").display());
        let name = project.file_name().unwrap();
        for (typed, leaf) in [(within.as_str(), Path::new("sub folder")), ("cd ..\r", Path::new(name))] {
            terminals.input(&shell.id, typed.as_bytes(), None).unwrap();
            let until = Instant::now() + Duration::from_secs(30);
            let mut told = false;
            while !told && Instant::now() < until {
                match listing.try_recv() {
                    Ok(shells) => told = shells.iter().any(|shell| Path::new(&shell.folder).ends_with(leaf)),
                    Err(_) => std::thread::sleep(Duration::from_millis(20)),
                }
            }
            assert!(told, "after {typed:?}: {:?}", terminals.list());
        }
        terminals.close(&shell.id).unwrap();
    }

    #[test]
    fn a_shell_that_exits_leaves_the_list_and_takes_no_more_typing() {
        let terminals = Arc::new(Terminals::default());
        let shell = terminals.open(&std::env::temp_dir(), None, SIZE).unwrap();
        let mut listing = terminals.listen();
        terminals.input(&shell.id, b"exit\r", None).unwrap();
        let until = Instant::now() + Duration::from_secs(20);
        while !terminals.list().is_empty() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(terminals.list().is_empty(), "the shell is still listed: {:?}", terminals.list());
        let mut told = None;
        while let Ok(shells) = listing.try_recv() {
            told = Some(shells);
        }
        assert_eq!(told, Some(Vec::new()), "every device hears that it went");
        assert!(terminals.input(&shell.id, b"x", None).is_ok(), "typing after a shell exits is ignored");
    }

    #[cfg(not(windows))]
    #[test]
    fn osc_7501_in_a_live_shell_updates_shell_program_status_and_broadcasts_listing() {
        let terminals = Arc::new(Terminals::default());
        let shell = terminals.open(&std::env::temp_dir(), None, SIZE).unwrap();
        let mut listing = terminals.listen();
        let cmd = b"printf '\\033]7501;state=working:msg=building\\007'; sleep 0.05; printf '\\033]7501;state=done:msg=ready\\007'\r";
        terminals.input(&shell.id, cmd, None).unwrap();

        let until = Instant::now() + Duration::from_secs(10);
        let mut saw_working = false;
        let mut saw_done = false;
        while Instant::now() < until && !(saw_working && saw_done) {
            while let Ok(shells) = listing.try_recv() {
                if let Some(cur) = shells.iter().find(|s| s.id == shell.id) {
                    match cur.program_status.as_ref().map(|p| (p.state.as_str(), p.detail.as_deref())) {
                        Some(("working", Some("building"))) => saw_working = true,
                        Some(("done", Some("ready"))) => saw_done = true,
                        _ => {}
                    }
                }
            }
            if !(saw_working && saw_done) {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        assert!(saw_working, "expected live OSC 7501 working broadcast, listed={:?}", terminals.list());
        assert!(saw_done, "expected live OSC 7501 done broadcast, listed={:?}", terminals.list());
        terminals.close(&shell.id).unwrap();
    }

    #[test]
    fn what_the_agent_ran_is_a_terminal_of_its_session_that_takes_no_typing() {
        let terminals = Terminals::default();
        let session = SessionId("w7".into());
        let folder = std::env::temp_dir();
        let mut listing = terminals.listen();
        terminals.agent_ran(&session, &folder, "$ cargo test\r\n");
        terminals.agent_ran(&session, &folder, "ok\r\n");
        let shells = listing.try_recv().unwrap();
        assert!(listing.try_recv().is_err(), "the terminal is listed once, when the agent first runs something");
        let agent = &shells[0];
        assert!(agent.agent && agent.session.as_ref() == Some(&session) && agent.title == AGENT);
        assert_eq!(terminals.watch(&agent.id).unwrap().replay, b"$ cargo test\r\nok\r\n");
        assert!(terminals.input(&agent.id, b"x", None).is_err());
        terminals.forget(&session);
        assert!(terminals.list().is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn closing_a_shell_ends_what_it_started_too() {
        let terminals = Arc::new(Terminals::default());
        let shell = terminals.open(&std::env::temp_dir(), None, Cells { cols: 100, rows: 30 }).unwrap();
        let mut watch = terminals.watch(&shell.id).unwrap();
        let marker = format!("icebow-child-{}", std::process::id());
        let start = format!(
            "Start-Process -WindowStyle Hidden pwsh -ArgumentList '-NoLogo','-Command','Start-Sleep 120 # {marker}'; echo started\r"
        );
        terminals.input(&shell.id, start.as_bytes(), None).unwrap();
        let said = heard_until(&mut watch, "started\r\n");
        assert!(said.contains("started"), "{said}");
        let running = || {
            let listed = std::process::Command::new("powershell.exe")
                .args(["-NoProfile", "-Command", "Get-CimInstance Win32_Process | % CommandLine"])
                .output()
                .unwrap();
            String::from_utf8_lossy(&listed.stdout).lines().filter(|line| line.contains(&marker)).count()
        };
        let until = Instant::now() + Duration::from_secs(10);
        while running() == 0 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(200));
        }
        assert!(running() > 0, "the child started");
        terminals.close(&shell.id).unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        while running() > 0 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(200));
        }
        assert_eq!(running(), 0, "the child ended with its shell");
    }

    #[cfg(unix)]
    #[test]
    fn closing_a_shell_ends_what_it_started_too() {
        let terminals = Arc::new(Terminals::default());
        let shell = terminals.open(&std::env::temp_dir(), None, Cells { cols: 100, rows: 30 }).unwrap();
        let mut watch = terminals.watch(&shell.id).unwrap();
        let note = std::env::temp_dir().join(format!("icebow-background-{}", std::process::id()));
        // One goes at the first asking, and one would rather not.
        let stays = format!("sh -c 'trap \"\" HUP; echo $$ >> {0}; while :; do sleep 1; done' &", note.display());
        let goes = format!("sh -c 'echo $$ >> {0}; exec sleep 120' &", note.display());
        terminals.input(&shell.id, format!("{stays} {goes} sleep 1; echo sta''rted\r").as_bytes(), None).unwrap();
        heard_until(&mut watch, "started\r\n");
        let started: Vec<i32> = std::fs::read_to_string(&note).unwrap().lines().map(|id| id.parse().unwrap()).collect();
        assert_eq!(started.len(), 2);
        let running = || started.iter().filter(|id| unsafe { libc::kill(**id, 0) } == 0).count();
        assert_eq!(running(), 2);
        terminals.close(&shell.id).unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        while running() > 0 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(running(), 0, "its background jobs ended with it");
        let _ = std::fs::remove_file(&note);
    }

    #[tokio::test]
    async fn a_dev_server_is_not_ready_because_something_else_has_its_port() {
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = taken.local_addr().unwrap().port();
        let fails = match cfg!(windows) {
            true => "Start-Sleep 2; Write-Output EADDRINUSE; exit 1",
            false => "sleep 2; echo EADDRINUSE; exit 1",
        };
        let terminals = Arc::new(Terminals::default());
        let (session, folder) = (SessionId("w1".into()), std::env::temp_dir());
        let started =
            terminals.start_dev_server(session, folder, fails.to_owned(), None, Some(port), None, 30).await.unwrap();
        assert!(!started.ready, "{}", started.output);
        assert!(started.shell.ended.is_some() && started.output.contains("EADDRINUSE"), "{}", started.output);
    }

    /// What a dev server runs that says it is at `port`, and that listens there once it can if it `serves`.
    fn says_it_is_at(port: u16, serves: bool) -> String {
        if cfg!(windows) {
            let listens = format!(
                "while ($true) {{ try {{ $l = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, {port}); \
                 $l.Start(); break }} catch {{ Start-Sleep -Milliseconds 5 }} }};"
            );
            let listens = if serves { &listens } else { "" };
            return format!("Write-Output 'Local: http://localhost:{port}'; {listens} Start-Sleep 60");
        }
        let listens = format!(
            "perl -MIO::Socket::INET -e 'until ($l = IO::Socket::INET->new(LocalAddr => \"127.0.0.1\", LocalPort => \
             {port}, Listen => 5, ReuseAddr => 1)) {{ select(undef, undef, undef, 0.005) }} sleep 60'"
        );
        format!("echo 'Local: http://localhost:{port}'; {}", if serves { &listens } else { "sleep 60" })
    }

    #[tokio::test]
    async fn a_dev_server_that_only_names_a_port_is_not_the_one_that_listens_there() {
        let terminals = Arc::new(Terminals::default());
        let start = |session: &str, port: u16, serves: bool, is_given: bool, wait: u64| {
            let (session, folder) = (SessionId(session.into()), std::env::temp_dir());
            let given = is_given.then_some(port);
            terminals.start_dev_server(session, folder, says_it_is_at(port, serves), None, given, None, wait)
        };
        let port_of = |socket: &std::net::TcpListener| socket.local_addr().unwrap().port();
        let [taken, free] = [0, 1].map(|_| std::net::TcpListener::bind("127.0.0.1:0").unwrap());
        let (taken_port, free_port) = (port_of(&taken), port_of(&free));
        drop(free);
        let (named, serves, late) = tokio::join!(
            start("w1", taken_port, false, false, 5),
            start("w2", free_port, true, true, 30),
            start("w3", free_port, false, true, 5),
        );
        let (named, serves, late) = (named.unwrap(), serves.unwrap(), late.unwrap());
        assert_eq!(named.shell.dev_server.and_then(|server| server.port), Some(taken_port), "{}", named.output);
        assert!(!named.ready, "a program that no terminal runs had the port before");
        assert!(serves.ready, "{}", serves.output);
        assert!(!late.ready, "the dev server of another session has the port");
    }

    #[tokio::test]
    async fn a_dev_server_that_gets_its_port_late_is_ready_then() {
        let terminals = Arc::new(Terminals::default());
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = taken.local_addr().unwrap().port();
        let (session, folder) = (SessionId("w1".into()), std::env::temp_dir());
        let waits = terminals.start_dev_server(session, folder, says_it_is_at(port, true), None, Some(port), None, 30);
        let lets_go = async {
            tokio::time::sleep(Duration::from_secs(4)).await;
            drop(taken);
        };
        let (started, ()) = tokio::join!(waits, lets_go);
        let started = started.unwrap();
        assert!(started.ready, "{}", started.output);
    }

    #[test]
    fn reading_terminal_strips_ansi_and_prefers_session_user_shell() {
        let terminals = Terminals::default();
        assert_eq!(terminals.read(None, None, None).unwrap(), "No terminals are open on this computer.");

        let session = SessionId("w9".into());
        let folder = PathBuf::from("/repo");
        terminals.agent_ran(&session, &folder, "agent output\r\n");

        let other = Pty::new(
            Shell {
                id: TerminalId("t1".into()),
                title: "pwsh".into(),
                folder: "/other".into(),
                session: Some(session.clone()),
                ended: None,
                cols: 80,
                rows: 24,
                agent: false,
                command: None,
                dev_server: None,
                program_status: None,
            },
            None,
        );
        other.show(b"other shell\r\n");

        let unrelated = Pty::with_privacy(
            Shell {
                id: TerminalId("t-signin".into()),
                title: "Sign in".into(),
                folder: "/".into(),
                session: None,
                ended: None,
                cols: 80,
                rows: 24,
                agent: false,
                command: Some("claude login".into()),
                dev_server: None,
                program_status: None,
            },
            None,
            true,
        );
        unrelated.show(b"oauth-secret-code\r\n");

        let mine = Pty::new(
            Shell {
                id: TerminalId("t2".into()),
                title: "pwsh".into(),
                folder: "/repo".into(),
                session: Some(session.clone()),
                ended: None,
                cols: 80,
                rows: 24,
                agent: false,
                command: None,
                dev_server: None,
                program_status: None,
            },
            None,
        );
        mine.show(b"\x1b[31merror[E0499]\x1b[0m: borrow\r\nline 2\r\n");

        {
            let mut all = held(&terminals.all);
            all.insert(TerminalId("t1".into()), other);
            all.insert(TerminalId("t-signin".into()), unrelated);
            all.insert(TerminalId("t2".into()), mine);
        }

        let got = terminals.read(Some(&session), None, Some(200)).unwrap();
        assert!(got.starts_with("Terminal t2 (pwsh, /repo, running)"), "{got}");
        assert!(got.contains("error[E0499]: borrow\nline 2"), "{got}");
        assert!(got.contains("Other open terminals: t1 (pwsh, /other, running)"), "{got}");
        assert!(!got.contains("t-signin"), "private sign-in terminals must not leak into session reads: {got}");

        let explicit = terminals.read(Some(&session), Some(&TerminalId("t1".into())), Some(10)).unwrap();
        assert!(explicit.starts_with("Terminal t1 (pwsh, /other, running)"), "{explicit}");
        assert!(explicit.contains("other shell"), "{explicit}");
        assert!(!explicit.contains("Other open terminals:"), "{explicit}");

        assert!(
            terminals.read(Some(&session), Some(&TerminalId("t-signin".into())), None).is_err(),
            "session-scoped read must refuse private sign-in terminals"
        );
        assert!(terminals.read(Some(&session), Some(&TerminalId("missing".into())), None).is_err());
    }

    #[test]
    fn stage_shells_are_visible_across_sessions_while_private_and_other_runs_stay_hidden() {
        let terminals = Terminals::default();
        let current = SessionId("w1242".into());
        let earlier = SessionId("w1240".into());

        let unowned_stage = Shell {
            id: TerminalId("t-unowned".into()),
            title: "zsh".into(),
            folder: "/repo".into(),
            session: None,
            ended: None,
            cols: 80,
            rows: 24,
            agent: false,
            command: None,
            dev_server: None,
            program_status: None,
        };
        let earlier_stage = Shell {
            id: TerminalId("t-earlier".into()),
            title: "zsh".into(),
            folder: "/repo".into(),
            session: Some(earlier.clone()),
            ended: None,
            cols: 80,
            rows: 24,
            agent: false,
            command: None,
            dev_server: None,
            program_status: None,
        };
        let signin = Shell {
            id: TerminalId("t-signin".into()),
            title: "zsh".into(),
            folder: "/".into(),
            session: None,
            ended: None,
            cols: 80,
            rows: 24,
            agent: false,
            command: Some("claude login".into()),
            dev_server: None,
            program_status: None,
        };
        let other_run = Shell {
            id: TerminalId("t-other-run".into()),
            title: "zsh".into(),
            folder: "/other".into(),
            session: Some(earlier.clone()),
            ended: None,
            cols: 80,
            rows: 24,
            agent: false,
            command: Some("cargo test".into()),
            dev_server: None,
            program_status: None,
        };
        let other_dev = Shell {
            id: TerminalId("t-other-dev".into()),
            title: "web".into(),
            folder: "/other".into(),
            session: Some(earlier.clone()),
            ended: None,
            cols: 80,
            rows: 24,
            agent: false,
            command: Some("npm run dev".into()),
            dev_server: Some(DevServer { name: Some("web".into()), port: Some(5173), url: None }),
            program_status: None,
        };
        let other_agent = Shell {
            id: TerminalId("agent-w1240".into()),
            title: "Agent".into(),
            folder: "/other".into(),
            session: Some(earlier),
            ended: None,
            cols: 80,
            rows: 24,
            agent: true,
            command: None,
            dev_server: None,
            program_status: None,
        };

        assert!(visible_to_session(&unowned_stage, &current));
        assert!(visible_to_session(&earlier_stage, &current));
        assert!(!visible_to_session(&signin, &current));
        assert!(!visible_to_session(&other_run, &current));
        assert!(!visible_to_session(&other_dev, &current));
        assert!(!visible_to_session(&other_agent, &current));

        let unowned_pty = Pty::new(unowned_stage, None);
        unowned_pty.show(b"older stage output\r\n");
        let earlier_pty = Pty::new(earlier_stage, None);
        earlier_pty.show(b"scripts/run-ios.sh failed\r\n");
        let signin_pty = Pty::with_privacy(signin, None, true);
        signin_pty.show(b"secret-token\r\n");
        let other_run_pty = Pty::new(other_run, None);
        other_run_pty.show(b"other session run\r\n");
        let other_dev_pty = Pty::new(other_dev, None);
        other_dev_pty.show(b"other session dev server\r\n");
        let other_agent_pty = Pty::new(other_agent, None);
        other_agent_pty.show(b"other session agent\r\n");

        {
            let mut all = held(&terminals.all);
            all.insert(TerminalId("t-unowned".into()), unowned_pty);
            all.insert(TerminalId("t-earlier".into()), earlier_pty);
            all.insert(TerminalId("t-signin".into()), signin_pty);
            all.insert(TerminalId("t-other-run".into()), other_run_pty);
            all.insert(TerminalId("t-other-dev".into()), other_dev_pty);
            all.insert(TerminalId("agent-w1240".into()), other_agent_pty);
        }

        // Default read for `current` picks the most recently active Stage shell (`t-earlier`)
        // and lists `t-unowned` as another open terminal, without leaking sign-in or other-session runs.
        let got = terminals.read(Some(&current), None, Some(200)).unwrap();
        assert!(got.starts_with("Terminal t-earlier (zsh, /repo, running)"), "{got}");
        assert!(got.contains("scripts/run-ios.sh failed"), "{got}");
        assert!(got.contains("Other open terminals: t-unowned (zsh, /repo, running)"), "{got}");
        assert!(!got.contains("t-signin"), "{got}");
        assert!(!got.contains("t-other-run"), "{got}");
        assert!(!got.contains("t-other-dev"), "{got}");
        assert!(!got.contains("agent-w1240"), "{got}");

        assert!(terminals.read(Some(&current), Some(&TerminalId("t-unowned".into())), None).is_ok());
        assert!(terminals.read(Some(&current), Some(&TerminalId("t-signin".into())), None).is_err());
        assert!(terminals.read(Some(&current), Some(&TerminalId("t-other-run".into())), None).is_err());
        assert!(terminals.read(Some(&current), Some(&TerminalId("t-other-dev".into())), None).is_err());
        assert!(terminals.read(Some(&current), Some(&TerminalId("agent-w1240".into())), None).is_err());
    }

    #[tokio::test]
    async fn dev_server_starts_detects_ready_pattern_stops_and_cleans_up_on_forget() {
        let terminals = Arc::new(Terminals::default());
        let session = SessionId("w-dev".into());
        let other_session = SessionId("w-other".into());
        let dir = std::env::temp_dir();

        // Start a lightweight dev server that prints a localhost URL and stays alive.
        let cmd = if cfg!(windows) {
            "Write-Output 'Local: http://127.0.0.1:45123'; Start-Sleep -Seconds 30".to_owned()
        } else {
            "printf 'Local: http://127.0.0.1:45123\\n'; sleep 30".to_owned()
        };
        let started = terminals
            .start_dev_server(
                session.clone(),
                dir.clone(),
                cmd.clone(),
                Some("web".into()),
                None,
                Some("127.0.0.1:45123".into()),
                10,
            )
            .await
            .unwrap();
        assert!(started.ready, "expected ready_pattern to trigger: {:?}", started.output);
        assert_eq!(started.shell.dev_server.as_ref().and_then(|s| s.port), Some(45123));
        assert_eq!(
            started.shell.dev_server.as_ref().and_then(|s| s.preview_url()).as_deref(),
            Some("http://localhost:45123")
        );

        // Another session cannot stop this session's dev server.
        assert!(terminals.stop_dev_servers(&other_session, Some("web")).is_err());

        // Stopping by name kills and removes it.
        let stopped = terminals.stop_dev_servers(&session, Some("web")).unwrap();
        assert_eq!(stopped.len(), 1);
        assert!(terminals.list().iter().all(|s| s.id != started.shell.id));

        // Starting again and calling forget(session) cleans up all session dev servers automatically.
        let again = terminals
            .start_dev_server(session.clone(), dir, cmd, Some("api".into()), None, Some("127.0.0.1:45123".into()), 10)
            .await
            .unwrap();
        assert!(terminals.list().iter().any(|s| s.id == again.shell.id));
        terminals.forget(&session);
        assert!(terminals.list().iter().all(|s| s.session.as_ref() != Some(&session)));
    }
}
