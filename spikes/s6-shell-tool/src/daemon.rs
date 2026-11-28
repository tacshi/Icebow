//! The daemon's half of the shell tool. Every command an agent sends runs in a PTY this process
//! owns, so its output is seen as it is written and a person can type into it while it runs.
//!
//! The tool server reaches it on a loopback port with a secret, one connection per command.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use serde_json::{Value, json};

/// What the person watching does: when a command's output shows `sees`, type `types` into it.
/// In Mayfly this would be a device attached to the terminal; here it is scripted.
#[derive(Clone)]
pub struct Reaction {
    pub sees: &'static str,
    pub types: &'static str,
}

#[derive(Default)]
struct Shared {
    reactions: Vec<Reaction>,
    watch: Vec<&'static str>,
    runs: Vec<Value>,
}

/// What one command's terminal has shown so far.
#[derive(Default)]
struct Seen {
    raw: Vec<u8>,
    first_output_ms: Option<u128>,
    marks: Vec<(&'static str, u128)>,
    typed: Vec<Value>,
    closed: bool,
}

pub struct Daemon {
    pub port: u16,
    pub token: String,
    shared: Arc<Mutex<Shared>>,
}

impl Daemon {
    pub fn start(default_cwd: PathBuf) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        let mut secret = [0u8; 16];
        std::fs::File::open("/dev/urandom")?.read_exact(&mut secret)?;
        let token: String = secret.iter().map(|b| format!("{b:02x}")).collect();
        let shared = Arc::new(Mutex::new(Shared::default()));
        let (state, expected) = (shared.clone(), token.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (state, expected, cwd) = (state.clone(), expected.clone(), default_cwd.clone());
                std::thread::spawn(move || {
                    let _ = serve(stream, &state, &expected, &cwd);
                });
            }
        });
        Ok(Self {
            port,
            token,
            shared,
        })
    }

    /// Sets what the person does during the next commands, and which words to time.
    pub fn person(&self, reactions: Vec<Reaction>, watch: Vec<&'static str>) {
        let mut shared = self.shared.lock().unwrap();
        shared.reactions = reactions;
        shared.watch = watch;
    }

    /// The commands that ran here since the last call.
    pub fn take_runs(&self) -> Vec<Value> {
        std::mem::take(&mut self.shared.lock().unwrap().runs)
    }
}

fn serve(stream: TcpStream, shared: &Arc<Mutex<Shared>>, expected: &str, cwd: &Path) -> Result<()> {
    let mut line = String::new();
    BufReader::new(stream.try_clone()?).read_line(&mut line)?;
    let request: Value = serde_json::from_str(&line)?;
    let answer = if request["token"] != json!(expected) {
        json!({ "failed": "wrong token" })
    } else {
        run(&request, shared, cwd).unwrap_or_else(|why| json!({ "failed": why.to_string() }))
    };
    writeln!(&stream, "{answer}")?;
    Ok(())
}

fn run(request: &Value, shared: &Arc<Mutex<Shared>>, default_cwd: &Path) -> Result<Value> {
    let command = request["command"].as_str().context("no command")?.to_owned();
    let cwd = request["cwd"]
        .as_str()
        .map_or_else(|| default_cwd.to_owned(), PathBuf::from);
    let limit = Duration::from_millis(request["timeout_ms"].as_u64().unwrap_or(120_000));
    let (reactions, watch) = {
        let shared = shared.lock().unwrap();
        (shared.reactions.clone(), shared.watch.clone())
    };

    let pair = native_pty_system().openpty(PtySize {
        rows: 24,
        cols: 120,
        pixel_width: 0,
        pixel_height: 0,
    })?;
    // No startup files, as in spike S1: the same shell on every machine.
    let mut shell = CommandBuilder::new("/bin/zsh");
    shell.args(["-f", "-c", &command]);
    shell.cwd(&cwd);
    shell.env("TERM", "xterm-256color");
    let mut child = pair.slave.spawn_command(shell)?;
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader()?;
    let mut keyboard = pair.master.take_writer()?;

    let began = Instant::now();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let sink = seen.clone();
    std::thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        let mut pending = reactions;
        while let Ok(n) = reader.read(&mut chunk) {
            if n == 0 {
                break;
            }
            let now = began.elapsed().as_millis();
            let mut seen = sink.lock().unwrap();
            seen.first_output_ms.get_or_insert(now);
            seen.raw.extend_from_slice(&chunk[..n]);
            let text = String::from_utf8_lossy(&seen.raw).into_owned();
            for word in &watch {
                if text.contains(word) && !seen.marks.iter().any(|(w, _)| w == word) {
                    seen.marks.push((word, now));
                }
            }
            pending.retain(|reaction| {
                if !text.contains(reaction.sees) {
                    return true;
                }
                let _ = keyboard.write_all(reaction.types.as_bytes());
                let _ = keyboard.flush();
                seen.typed
                    .push(json!({ "saw": reaction.sees, "typed": reaction.types, "at_ms": now }));
                false
            });
        }
        sink.lock().unwrap().closed = true;
    });

    let mut timed_out = false;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if began.elapsed() > limit {
            timed_out = true;
            let _ = child.kill();
            break child.wait()?;
        }
        std::thread::sleep(Duration::from_millis(15));
    };
    let ms = began.elapsed().as_millis();
    // The last of the output can arrive just after the exit.
    let until = Instant::now() + Duration::from_millis(400);
    while !seen.lock().unwrap().closed && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    let seen = seen.lock().unwrap();
    let marks: serde_json::Map<String, Value> = seen
        .marks
        .iter()
        .map(|(word, at)| ((*word).to_owned(), json!(at)))
        .collect();
    let record = json!({
        "command": command,
        "cwd": cwd,
        "exit_code": status.exit_code(),
        "signal": status.signal(),
        "timed_out": timed_out,
        "ms": ms,
        "first_output_ms": seen.first_output_ms,
        "seen_at_ms": marks,
        "person_typed": seen.typed,
        "output": plain(&String::from_utf8_lossy(&seen.raw)),
    });
    shared.lock().unwrap().runs.push(record.clone());
    Ok(record)
}

/// Terminal output as text: escape sequences and carriage returns removed.
fn plain(raw: &str) -> String {
    let mut out = String::new();
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' {
                            break;
                        }
                        if c == '\u{1b}' {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\r' => {}
            c => out.push(c),
        }
    }
    out
}
