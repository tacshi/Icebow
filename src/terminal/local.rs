use std::path::PathBuf;

use icebow_proto::TerminalId;

pub(crate) const LOCAL_TERMINAL_PREFIX: &str = "local-";

pub(crate) fn is_local_terminal_id(id: &TerminalId) -> bool {
    id.0.starts_with(LOCAL_TERMINAL_PREFIX)
}

pub(crate) const fn local_fallback_supported() -> bool {
    cfg!(any(target_os = "linux", target_os = "macos", target_os = "windows"))
}

#[derive(Debug)]
#[cfg_attr(
    not(any(target_os = "linux", target_os = "macos", target_os = "windows")),
    expect(dead_code, reason = "only desktop has local shells to hear from")
)]
pub(crate) enum LocalEvent {
    Output { id: TerminalId, data: Vec<u8> },
    Exited { id: TerminalId },
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod desktop {
    use std::{
        collections::{HashMap, VecDeque},
        io::{Read, Write},
        path::{Path, PathBuf},
        sync::{
            Arc, Mutex, MutexGuard,
            atomic::{AtomicU64, Ordering},
            mpsc,
        },
        time::Duration,
    };

    use icebow_proto::{Cells, Shell, TerminalId};
    use portable_pty::{Child, ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
    use tokio::sync::mpsc::UnboundedSender;

    use super::{LOCAL_TERMINAL_PREFIX, LocalEvent};

    const KEPT: usize = 256 * 1024;
    const CHUNK: usize = 16 * 1024;
    const MOST_LOCAL: usize = 32;
    const DRAINS: Duration = Duration::from_secs(2);

    fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
        lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn size_of(cells: Cells) -> PtySize {
        PtySize { rows: cells.rows, cols: cells.cols, pixel_width: 0, pixel_height: 0 }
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

    struct LocalPty {
        input: Mutex<Option<mpsc::Sender<Vec<u8>>>>,
        master: Mutex<Option<Box<dyn MasterPty + Send>>>,
        killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
        tail: Mutex<Tail>,
    }

    impl LocalPty {
        fn write(&self, data: &[u8]) -> bool {
            held(&self.input).as_ref().is_some_and(|input| input.send(data.to_vec()).is_ok())
        }

        fn resize(&self, size: Cells) {
            if let Some(master) = held(&self.master).as_ref() {
                let _ = master.resize(size_of(size));
            }
        }

        fn end(&self) {
            let _ = held(&self.killer).kill();
            self.finish_io();
        }

        fn finish_io(&self) {
            held(&self.input).take();
            held(&self.master).take();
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

    pub(crate) fn resolve_folder(preferred: Option<PathBuf>) -> PathBuf {
        if let Some(dir) = preferred.filter(|p| p.is_dir()) {
            return dir;
        }
        if let Some(home) = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
        {
            return home;
        }
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    }

    pub(crate) struct LocalTerminals {
        all: Mutex<HashMap<TerminalId, Arc<LocalPty>>>,
        next: AtomicU64,
        events: UnboundedSender<LocalEvent>,
    }

    impl LocalTerminals {
        pub(crate) fn new(events: UnboundedSender<LocalEvent>) -> Arc<Self> {
            Arc::new(Self { all: Mutex::new(HashMap::new()), next: AtomicU64::new(1), events })
        }

        pub(crate) fn open(self: &Arc<Self>, folder: Option<PathBuf>, size: Cells) -> Result<Shell, String> {
            let (shell, args) = program();
            self.open_command(&shell, &args, folder, size)
        }

        pub(crate) fn open_command(
            self: &Arc<Self>,
            program_path: &Path,
            args: &[&str],
            folder: Option<PathBuf>,
            size: Cells,
        ) -> Result<Shell, String> {
            if held(&self.all).len() >= MOST_LOCAL {
                return Err(format!("Icebow already has {MOST_LOCAL} local shells open. Close one first."));
            }
            let size = if size.usable() { size } else { Cells { cols: 80, rows: 24 } };
            let dir = resolve_folder(folder);
            let pair = native_pty_system()
                .openpty(size_of(size))
                .map_err(|why| format!("Could not open a local terminal: {why}."))?;
            let mut command = CommandBuilder::new(program_path);
            command.args(args);
            command.cwd(&dir);
            command.env("TERM", "xterm-256color");
            command.env("COLORTERM", "truecolor");
            command.env("TERM_PROGRAM", "Icebow");
            let child = pair
                .slave
                .spawn_command(command)
                .map_err(|why| format!("{} could not start: {why}.", program_path.display()))?;
            drop(pair.slave);
            let reader = pair
                .master
                .try_clone_reader()
                .map_err(|why| format!("Could not read local terminal output: {why}."))?;
            let writer =
                pair.master.take_writer().map_err(|why| format!("Could not open local terminal input: {why}."))?;
            let id = TerminalId(format!("{LOCAL_TERMINAL_PREFIX}{}", self.next.fetch_add(1, Ordering::Relaxed)));
            let (input_tx, input_rx) = mpsc::channel();
            std::thread::Builder::new()
                .name(format!("local terminal {} input", id.0))
                .spawn(move || type_into(writer, &input_rx))
                .map_err(|why| format!("Could not start local terminal input thread: {why}."))?;

            let pty = Arc::new(LocalPty {
                input: Mutex::new(Some(input_tx)),
                master: Mutex::new(Some(pair.master)),
                killer: Mutex::new(child.clone_killer()),
                tail: Mutex::new(Tail::default()),
            });
            held(&self.all).insert(id.clone(), pty.clone());

            let (read_done_tx, read_done_rx) = mpsc::channel::<()>();
            let reader_pty = pty.clone();
            let reader_events = self.events.clone();
            let reader_id = id.clone();
            if let Err(why) =
                std::thread::Builder::new().name(format!("local terminal {} output", id.0)).spawn(move || {
                    read_output(reader, &reader_id, &reader_pty, &reader_events);
                    drop(read_done_tx);
                })
            {
                held(&self.all).remove(&id);
                pty.end();
                return Err(format!("Could not read local terminal output: {why}."));
            }

            let terminals = Arc::downgrade(self);
            let wait_id = id.clone();
            let wait_pty = pty.clone();
            if let Err(why) = std::thread::Builder::new()
                .name(format!("local terminal {} exit", id.0))
                .spawn(move || LocalTerminals::wait_exit(terminals, child, &wait_id, &wait_pty, &read_done_rx))
            {
                held(&self.all).remove(&id);
                pty.end();
                return Err(format!("Could not watch local terminal exit: {why}."));
            }

            Ok(Shell {
                id,
                title: named(program_path),
                folder: dir.to_string_lossy().into_owned(),
                session: None,
                ended: None,
                cols: size.cols,
                rows: size.rows,
                agent: false,
                command: None,
                dev_server: None,
                program_status: None,
            })
        }

        fn wait_exit(
            terminals: std::sync::Weak<Self>,
            mut child: Box<dyn Child + Send + Sync>,
            id: &TerminalId,
            pty: &LocalPty,
            drained: &mpsc::Receiver<()>,
        ) {
            let _ = child.wait();
            let _ = drained.recv_timeout(DRAINS);
            pty.finish_io();
            if let Some(terminals) = terminals.upgrade() {
                held(&terminals.all).remove(id);
                let _ = terminals.events.send(LocalEvent::Exited { id: id.clone() });
            }
        }

        pub(crate) fn replay(&self, id: &TerminalId) -> Option<Vec<u8>> {
            let pty = held(&self.all).get(id).cloned()?;
            Some(held(&pty.tail).replay())
        }

        pub(crate) fn input(&self, id: &TerminalId, data: &[u8]) -> bool {
            held(&self.all).get(id).cloned().is_some_and(|pty| pty.write(data))
        }

        pub(crate) fn resize(&self, id: &TerminalId, size: Cells) {
            if let Some(pty) = held(&self.all).get(id).cloned() {
                pty.resize(size);
            }
        }

        pub(crate) fn close(&self, id: &TerminalId) {
            if let Some(pty) = held(&self.all).remove(id) {
                pty.end();
            }
        }

        pub(crate) fn close_all(&self) {
            let all: Vec<Arc<LocalPty>> = held(&self.all).drain().map(|(_, pty)| pty).collect();
            for pty in all {
                pty.end();
            }
        }
    }

    impl Drop for LocalTerminals {
        fn drop(&mut self) {
            self.close_all();
        }
    }

    fn type_into(mut writer: Box<dyn Write + Send>, typed: &mpsc::Receiver<Vec<u8>>) {
        while let Ok(bytes) = typed.recv() {
            if writer.write_all(&bytes).is_err() || writer.flush().is_err() {
                break;
            }
        }
    }

    fn read_output(
        mut reader: Box<dyn Read + Send>,
        id: &TerminalId,
        pty: &LocalPty,
        events: &UnboundedSender<LocalEvent>,
    ) {
        let mut buf = [0u8; CHUNK];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let data = buf[..n].to_vec();
                    held(&pty.tail).keep(&data);
                    let _ = events.send(LocalEvent::Output { id: id.clone(), data });
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use std::time::Duration;

        use super::*;

        #[test]
        fn local_pty_runs_command_streams_output_replays_and_exits() {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let locals = LocalTerminals::new(tx);
            let (program, args): (&Path, &[&str]) = if cfg!(windows) {
                (Path::new("cmd.exe"), &["/C", "echo icebow-local-ok"])
            } else {
                (Path::new("/bin/sh"), &["-c", "echo icebow-local-ok"])
            };
            let shell = locals.open_command(program, args, None, Cells { cols: 80, rows: 24 }).unwrap();
            assert!(super::super::is_local_terminal_id(&shell.id));

            let mut collected = Vec::new();
            let mut exited = false;
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while std::time::Instant::now() < deadline && !exited {
                match rx.try_recv() {
                    Ok(LocalEvent::Output { id, data }) if id == shell.id => collected.extend_from_slice(&data),
                    Ok(LocalEvent::Exited { id }) if id == shell.id => exited = true,
                    Ok(_) => {}
                    Err(_) => std::thread::sleep(Duration::from_millis(20)),
                }
            }
            let text = String::from_utf8_lossy(&collected);
            assert!(text.contains("icebow-local-ok"), "expected output to contain marker, got: {text:?}");
            assert!(exited, "expected local pty to emit Exited event");
        }

        #[test]
        fn dropping_local_terminals_kills_running_pty_without_arc_cycle() {
            let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
            let locals = LocalTerminals::new(tx);
            let weak = Arc::downgrade(&locals);
            let (program, args): (&Path, &[&str]) = if cfg!(windows) {
                (Path::new("cmd.exe"), &["/C", "ping -n 30 127.0.0.1 >nul"])
            } else {
                (Path::new("/bin/sh"), &["-c", "sleep 30"])
            };
            let _shell = locals.open_command(program, args, None, Cells { cols: 80, rows: 24 }).unwrap();
            drop(locals);
            assert_eq!(
                weak.strong_count(),
                0,
                "wait_exit thread must hold Weak<LocalTerminals> so dropping the owner runs Drop::close_all"
            );
        }

        #[test]
        fn local_pty_takes_input_resizes_and_closes_cleanly() {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let locals = LocalTerminals::new(tx);
            let (program, args): (&Path, &[&str]) =
                if cfg!(windows) { (Path::new("cmd.exe"), &[]) } else { (Path::new("/bin/sh"), &[]) };
            let shell = locals.open_command(program, args, None, Cells { cols: 80, rows: 24 }).unwrap();
            locals.resize(&shell.id, Cells { cols: 100, rows: 30 });
            assert!(locals.input(&shell.id, b"echo pong-local-pty\n"));

            let mut collected = Vec::new();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while std::time::Instant::now() < deadline {
                if let Ok(LocalEvent::Output { id, data }) = rx.try_recv()
                    && id == shell.id
                {
                    collected.extend_from_slice(&data);
                    if String::from_utf8_lossy(&collected).contains("pong-local-pty") {
                        break;
                    }
                } else {
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            assert!(
                String::from_utf8_lossy(&collected).contains("pong-local-pty"),
                "expected echoed marker, got: {:?}",
                String::from_utf8_lossy(&collected)
            );
            let replay = locals.replay(&shell.id).unwrap_or_default();
            assert!(String::from_utf8_lossy(&replay).contains("pong-local-pty"));
            locals.close(&shell.id);
            assert!(locals.replay(&shell.id).is_none());
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
mod mobile {
    use std::{path::PathBuf, sync::Arc};

    use icebow_proto::{Cells, Shell, TerminalId};
    use tokio::sync::mpsc::UnboundedSender;

    use super::LocalEvent;

    pub(crate) struct LocalTerminals;

    impl LocalTerminals {
        pub(crate) fn new(_events: UnboundedSender<LocalEvent>) -> Arc<Self> {
            Arc::new(Self)
        }

        pub(crate) fn open(self: &Arc<Self>, _folder: Option<PathBuf>, _size: Cells) -> Result<Shell, String> {
            Err("Local shells are only available on desktop.".to_owned())
        }

        pub(crate) fn replay(&self, _id: &TerminalId) -> Option<Vec<u8>> {
            None
        }

        pub(crate) fn input(&self, _id: &TerminalId, _data: &[u8]) -> bool {
            false
        }

        pub(crate) fn resize(&self, _id: &TerminalId, _size: Cells) {}

        pub(crate) fn close(&self, _id: &TerminalId) {}

        pub(crate) fn close_all(&self) {}
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub(crate) use desktop::LocalTerminals;
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub(crate) use mobile::LocalTerminals;

pub(crate) fn preferred_local_folder(
    session_project_paths: &[String],
    chosen_project_paths: &[String],
) -> Option<PathBuf> {
    session_project_paths.iter().chain(chosen_project_paths.iter()).map(PathBuf::from).find(|path| path.is_dir())
}
