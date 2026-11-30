mod job;

use std::{
    collections::{BTreeMap, VecDeque},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
};

use anyhow::{Context, Result, anyhow};
use portable_pty::{Child, ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use tern_proto::{Cells, SessionId, Shell, TerminalId};
use tokio::sync::broadcast;

use self::job::Tree;

const KEPT: usize = 256 * 1024;
const CHUNK: usize = 16 * 1024;
const MOST: usize = 32;
const AGENT: &str = "Agent";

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

struct Process {
    input: Mutex<Box<dyn Write + Send>>,
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    tree: Option<Tree>,
}

impl Process {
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
}

impl Pty {
    fn new(shell: Shell, process: Option<Process>) -> Arc<Self> {
        Arc::new(Self {
            shell: Mutex::new(shell),
            process,
            tail: Mutex::new(Tail::default()),
            out: broadcast::channel(1024).0,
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
        let shells = held(&self.all).values().filter(|pty| pty.process.is_some()).count();
        if shells >= MOST {
            return Err(anyhow!("This host has {MOST} terminals open already. Close one first."));
        }
        let size = if size.usable() { size } else { Cells { cols: 80, rows: 24 } };
        let pair = native_pty_system().openpty(size_of(size)).map_err(|why| anyhow!("no terminal: {why}"))?;
        let (shell, given) = program();
        let mut command = CommandBuilder::new(&shell);
        command.args(given);
        command.cwd(folder);
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        command.env("TERM_PROGRAM", "Tern");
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
        std::thread::Builder::new()
            .name(format!("terminal {} output", id.0))
            .spawn(move || read(reader, &reading))
            .context("could not read the terminal")?;
        let terminals = self.clone();
        std::thread::Builder::new()
            .name(format!("terminal {} exit", id.0))
            .spawn(move || terminals.wait(child, &pty))
            .context("could not watch the terminal")?;
        self.told();
        Ok(listed)
    }

    fn wait(&self, mut child: Box<dyn Child + Send + Sync>, pty: &Pty) {
        let code = child.wait().map_or(1, |status| status.exit_code());
        held(&pty.shell).ended = Some(code);
        if let Some(process) = &pty.process {
            process.end();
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
        let mut input = held(&process.input);
        input.write_all(data).and_then(|()| input.flush()).context("the shell did not take the input")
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
    loop {
        match reader.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(n) => pty.show(&chunk[..n]),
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

    #[test]
    fn a_shell_runs_in_its_folder_and_answers_what_is_typed() {
        let terminals = Arc::new(Terminals::default());
        let folder = std::env::temp_dir();
        let shell = terminals.open(&folder, None, Cells { cols: 100, rows: 30 }).unwrap();
        assert_eq!(terminals.list(), std::slice::from_ref(&shell));
        let mut watch = terminals.watch(&shell.id).unwrap();
        terminals.input(&shell.id, b"echo tern-$((6*7))\r").unwrap();
        let said = heard_until(&terminals, &shell.id, &mut watch, "tern-42");
        assert!(said.contains("tern-42"), "{said}");
        terminals.resize(&shell.id, Cells { cols: 120, rows: 40 }).unwrap();
        assert_eq!((terminals.list()[0].cols, terminals.list()[0].rows), (120, 40));
        let replay = terminals.watch(&shell.id).unwrap().replay;
        assert!(String::from_utf8_lossy(&replay).contains("tern-42"));
        terminals.close(&shell.id).unwrap();
        assert!(terminals.list().is_empty());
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
        let marker = format!("tern-child-{}", std::process::id());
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
