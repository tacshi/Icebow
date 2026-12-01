mod job;
mod printed;
pub(crate) mod run;

use std::{
    collections::{BTreeMap, VecDeque},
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
use gannet_proto::{Bytes, Cells, Ran, SessionId, Shell, TerminalId};
use portable_pty::{Child, ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use tokio::sync::{broadcast, oneshot};

use self::{job::Tree, printed::printed};

const KEPT: usize = 256 * 1024;
const CHUNK: usize = 16 * 1024;
const MOST: usize = 32;
const AGENT: &str = "Agent";
const DRAINS: Duration = Duration::from_secs(2);
const ASKS_WHERE: &[u8] = b"\x1b[6n";
const AT_START: &[u8] = b"\x1b[1;1R";

#[derive(Debug, Clone)]
pub(crate) enum Out {
    Data(Arc<[u8]>),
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
    input: Mutex<Box<dyn Write + Send>>,
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    tree: Option<Tree>,
}

impl Process {
    fn write(&self, data: &[u8]) -> std::io::Result<()> {
        let mut input = held(&self.input);
        input.write_all(data).and_then(|()| input.flush())
    }

    fn end(&self) {
        let _ = held(&self.killer).kill();
        if let Some(tree) = &self.tree {
            tree.end();
        }
        held(&self.master).take();
    }
}

struct Pty {
    shell: Mutex<Shell>,
    process: Option<Process>,
    tail: Mutex<Tail>,
    out: broadcast::Sender<Out>,
    closed: AtomicBool,
}

impl Pty {
    fn new(shell: Shell, process: Option<Process>) -> Arc<Self> {
        Arc::new(Self {
            shell: Mutex::new(shell),
            process,
            tail: Mutex::new(Tail::default()),
            out: broadcast::channel(1024).0,
            closed: AtomicBool::new(false),
        })
    }

    fn show(&self, data: &[u8]) {
        let mut tail = held(&self.tail);
        tail.keep(data);
        let _ = self.out.send(Out::Data(Arc::from(data)));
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

/// A program, its arguments and what is set for it, as one line of the shell a terminal runs.
pub(crate) fn line_of(argv: &[String], env: &std::collections::BTreeMap<String, String>) -> String {
    if cfg!(windows) {
        let quoted = |word: &str| format!("'{}'", word.replace('\'', "''"));
        let set = env.iter().map(|(key, value)| format!("$env:{key}={}; ", quoted(value)));
        let words = argv.iter().map(|word| quoted(word)).collect::<Vec<_>>().join(" ");
        return format!("{}& {words}", set.collect::<String>());
    }
    let plain = |word: &str| {
        !word.is_empty() && word.chars().all(|letter| letter.is_ascii_alphanumeric() || "-_./:=@%+,".contains(letter))
    };
    let quoted = |word: &str| if plain(word) { word.to_owned() } else { format!("'{}'", word.replace('\'', "'\\''")) };
    let set = env.iter().map(|(key, value)| format!("{key}={} ", quoted(value)));
    format!("{}{}", set.collect::<String>(), argv.iter().map(|word| quoted(word)).collect::<Vec<_>>().join(" "))
}

fn named(shell: &Path) -> String {
    shell.file_stem().map_or_else(|| "shell".to_owned(), |stem| stem.to_string_lossy().into_owned())
}

fn agent_of(session: &SessionId) -> TerminalId {
    TerminalId(format!("agent-{}", session.0))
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

    fn pty(&self, id: &TerminalId) -> Result<Arc<Pty>> {
        held(&self.all).get(id).cloned().ok_or_else(|| anyhow!("That terminal is closed."))
    }

    pub(crate) fn open(self: &Arc<Self>, folder: &Path, session: Option<SessionId>, size: Cells) -> Result<Shell> {
        self.start(folder, session, size, None)
    }

    pub(crate) fn run(
        self: &Arc<Self>,
        folder: &Path,
        session: Option<SessionId>,
        size: Cells,
        command: &str,
    ) -> Result<(Shell, oneshot::Receiver<Ran>)> {
        let (to, ran) = oneshot::channel();
        let shell = self.start(folder, session, size, Some(Report { command: command.to_owned(), to }))?;
        Ok((shell, ran))
    }

    fn start(
        self: &Arc<Self>,
        folder: &Path,
        session: Option<SessionId>,
        size: Cells,
        report: Option<Report>,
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
        if let Some(report) = &report {
            command.args(only(&report.command));
        }
        command.cwd(folder);
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        command.env("TERM_PROGRAM", "Gannet");
        let child =
            pair.slave.spawn_command(command).map_err(|why| anyhow!("{} could not start: {why}", shell.display()))?;
        drop(pair.slave);
        let reader = pair.master.try_clone_reader().map_err(|why| anyhow!("no terminal output: {why}"))?;
        let input = pair.master.take_writer().map_err(|why| anyhow!("no terminal input: {why}"))?;
        let id = TerminalId(format!("t{}", self.next.fetch_add(1, Ordering::Relaxed)));
        let listed = Shell {
            id: id.clone(),
            title: named(&shell),
            folder: folder.to_string_lossy().into_owned(),
            session,
            ended: None,
            cols: size.cols,
            rows: size.rows,
            agent: false,
            command: report.as_ref().map(|report| report.command.clone()),
        };
        let process = Process {
            input: Mutex::new(input),
            master: Mutex::new(Some(pair.master)),
            killer: Mutex::new(child.clone_killer()),
            tree: Tree::of(child.process_id()),
        };
        let pty = Pty::new(listed.clone(), Some(process));
        held(&self.all).insert(id.clone(), pty.clone());
        let reading = pty.clone();
        let (read_all, drained) = mpsc::channel::<()>();
        std::thread::Builder::new()
            .name(format!("terminal {} output", id.0))
            .spawn(move || {
                read(reader, &reading);
                drop(read_all);
            })
            .context("could not read the terminal")?;
        let terminals = self.clone();
        std::thread::Builder::new()
            .name(format!("terminal {} exit", id.0))
            .spawn(move || terminals.wait(child, &pty, &drained, report))
            .context("could not watch the terminal")?;
        self.told();
        Ok(listed)
    }

    /// Waits for the shell to end. A command that was run stays, to show how it ended; a shell of
    /// the person's own goes once it exits, as with `exit`.
    fn wait(
        &self,
        mut child: Box<dyn Child + Send + Sync>,
        pty: &Pty,
        drained: &mpsc::Receiver<()>,
        report: Option<Report>,
    ) {
        let code = child.wait().map_or(1, |status| status.exit_code());
        let _ = drained.recv_timeout(DRAINS);
        if let Some(process) = &pty.process {
            process.end();
        }
        let id = {
            let mut shell = held(&pty.shell);
            shell.ended = Some(code);
            shell.id.clone()
        };
        match report {
            Some(report) => report.send(pty, code),
            None => drop(held(&self.all).remove(&id)),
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
                    },
                    None,
                )
            });
            (pty.clone(), new)
        };
        pty.show(shown.as_bytes());
        if new {
            self.told();
        }
    }

    pub(crate) fn forget(&self, session: &SessionId) {
        if held(&self.all).remove(&agent_of(session)).is_some() {
            self.told();
        }
    }

    pub(crate) fn watch(&self, id: &TerminalId) -> Result<Watch> {
        let pty = self.pty(id)?;
        let tail = held(&pty.tail);
        Ok(Watch { replay: tail.replay(), heard: pty.out.subscribe() })
    }

    pub(crate) fn input(&self, id: &TerminalId, data: &[u8]) -> Result<()> {
        let pty = self.pty(id)?;
        let Some(process) = &pty.process else {
            return Err(anyhow!("This terminal shows what the agent ran. Type in a shell of your own."));
        };
        if held(&pty.shell).ended.is_some() {
            return Err(anyhow!("That shell has ended."));
        }
        process.write(data).context("the shell did not take the input")
    }

    pub(crate) fn resize(&self, id: &TerminalId, size: Cells) -> Result<()> {
        let pty = self.pty(id)?;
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
        let Some(process) = &pty.process else { return Ok(()) };
        if let Some(master) = held(&process.master).as_ref() {
            master.resize(size_of(size)).map_err(|why| anyhow!("the terminal could not be resized: {why}"))?;
        }
        Ok(())
    }

    pub(crate) fn close(&self, id: &TerminalId) -> Result<()> {
        let pty = held(&self.all).remove(id).ok_or_else(|| anyhow!("That terminal is closed already."))?;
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

fn read(mut reader: Box<dyn Read + Send>, pty: &Pty) {
    let mut chunk = vec![0_u8; CHUNK];
    let mut opening = cfg!(windows);
    loop {
        match reader.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                let mut data = &chunk[..n];
                if std::mem::take(&mut opening)
                    && let Some(rest) = data.strip_prefix(ASKS_WHERE)
                    && let Some(process) = &pty.process
                {
                    let _ = process.write(AT_START);
                    data = rest;
                }
                if !data.is_empty() {
                    pty.show(data);
                }
            }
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

    fn heard_until(terminals: &Terminals, id: &TerminalId, watch: &mut Watch, wanted: &str) -> String {
        let mut said = String::from_utf8_lossy(&watch.replay).into_owned();
        let until = Instant::now() + Duration::from_secs(20);
        while !said.contains(wanted) && Instant::now() < until {
            match watch.heard.try_recv() {
                Ok(Out::Data(data)) => {
                    let data = String::from_utf8_lossy(&data);
                    if data.contains("\x1b[6n") {
                        terminals.input(id, b"\x1b[1;1R").unwrap();
                    }
                    said.push_str(&data);
                }
                Ok(Out::Ended) => break,
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        said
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
            "Write-Output gannet-$(6*7); Write-Output (Split-Path -Leaf (Get-Location)); exit 3"
        } else {
            "echo gannet-$((6*7)); basename \"$PWD\"; exit 3"
        };
        let (shell, ran) = terminals.run(&folder, Some(SessionId("w7".into())), SIZE, failing).unwrap();
        assert_eq!(shell.command.as_deref(), Some(failing));
        assert_eq!(shell.session, Some(SessionId("w7".into())));
        let ran = ran_within(ran);
        assert_eq!((ran.code, ran.stopped, ran.cut), (3, false, false));
        let leaf = folder.file_name().unwrap().to_string_lossy();
        assert!(ran.printed.ends_with(&format!("gannet-42\n{leaf}")), "{:?}", ran.printed);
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
    fn a_command_closed_before_it_ends_says_it_was_stopped() {
        let terminals = Arc::new(Terminals::default());
        let waits = if cfg!(windows) { "Write-Output waiting; Start-Sleep 60" } else { "echo waiting; sleep 60" };
        let (shell, ran) = terminals.run(&std::env::temp_dir(), Some(SessionId("w7".into())), SIZE, waits).unwrap();
        let mut watch = terminals.watch(&shell.id).unwrap();
        assert!(heard_until(&terminals, &shell.id, &mut watch, "waiting").contains("waiting"));
        terminals.close(&shell.id).unwrap();
        let ran = ran_within(ran);
        assert!(ran.stopped);
        assert!(ran.printed.ends_with("waiting"), "{:?}", ran.printed);
    }

    #[test]
    fn a_shell_runs_in_its_folder_and_answers_what_is_typed() {
        let terminals = Arc::new(Terminals::default());
        let folder = std::env::temp_dir();
        let shell = terminals.open(&folder, None, Cells { cols: 100, rows: 30 }).unwrap();
        assert_eq!(terminals.list(), std::slice::from_ref(&shell));
        let mut watch = terminals.watch(&shell.id).unwrap();
        terminals.input(&shell.id, b"echo gannet-$((6*7))\r").unwrap();
        let said = heard_until(&terminals, &shell.id, &mut watch, "gannet-42");
        assert!(said.contains("gannet-42"), "{said}");
        terminals.resize(&shell.id, Cells { cols: 120, rows: 40 }).unwrap();
        assert_eq!((terminals.list()[0].cols, terminals.list()[0].rows), (120, 40));
        let replay = terminals.watch(&shell.id).unwrap().replay;
        assert!(String::from_utf8_lossy(&replay).contains("gannet-42"));
        terminals.close(&shell.id).unwrap();
        assert!(terminals.list().is_empty());
        assert!(terminals.input(&shell.id, b"x").is_err());
    }

    #[test]
    fn a_shell_that_exits_leaves_the_list_and_takes_no_more_typing() {
        let terminals = Arc::new(Terminals::default());
        let shell = terminals.open(&std::env::temp_dir(), None, SIZE).unwrap();
        let mut listing = terminals.listen();
        terminals.input(&shell.id, b"exit\r").unwrap();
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
        assert!(terminals.input(&shell.id, b"x").is_err());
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
        assert!(terminals.input(&agent.id, b"x").is_err());
        terminals.forget(&session);
        assert!(terminals.list().is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn closing_a_shell_ends_what_it_started_too() {
        let terminals = Arc::new(Terminals::default());
        let shell = terminals.open(&std::env::temp_dir(), None, Cells { cols: 100, rows: 30 }).unwrap();
        let mut watch = terminals.watch(&shell.id).unwrap();
        let marker = format!("gannet-child-{}", std::process::id());
        let start = format!(
            "Start-Process -WindowStyle Hidden pwsh -ArgumentList '-NoLogo','-Command','Start-Sleep 120 # {marker}'; echo started\r"
        );
        terminals.input(&shell.id, start.as_bytes()).unwrap();
        let said = heard_until(&terminals, &shell.id, &mut watch, "started\r\n");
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
}
