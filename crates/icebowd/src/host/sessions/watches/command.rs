//! Running a command in the background and watching it to its end. Icebow starts it, so the person may
//! be asked first, as for one the agent runs in a shell of its own.

use std::{path::Path, process::Stdio, time::Duration};

use anyhow::{Context, Result};
use icebow_proto::TaskState;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader},
    process::{Child, Command},
    sync::mpsc::{UnboundedSender, unbounded_channel},
    time::Instant,
};

use super::{format_command_wakeup, under_way::Watching};
use crate::machine::terminals::Tree;

/// How often its last line is shown as how it goes.
const SAYS_AGAIN: Duration = Duration::from_secs(2);
/// How long what it printed last may take to come once it ended: something it left running may hold on
/// to its output.
const LAST_WORDS: Duration = Duration::from_secs(1);
/// A longer line is handed on in parts.
const MOST_AT_ONCE: u64 = 64 * 1024;

/// `command`, to be run by this computer's shell.
fn in_shell(command: &str) -> Command {
    #[cfg(windows)]
    {
        let mut c = Command::new("cmd");
        // `cmd` reads its line as written, so quotes must not be escaped. `/S` strips the outer pair alone.
        c.args(["/D", "/S", "/C"]).raw_arg(format!("\"{command}\"")).creation_flags(0x0800_0000);
        c
    }
    #[cfg(not(windows))]
    {
        let mut c = Command::new("sh");
        c.args(["-c", command]);
        #[cfg(unix)]
        c.process_group(0);
        c
    }
}

/// Hands on each line of what a command prints, which may not be all text.
fn hand_on(printed: Option<impl AsyncRead + Unpin + Send + 'static>, to: &UnboundedSender<String>) {
    let Some(printed) = printed else { return };
    let to = to.clone();
    tokio::spawn(async move {
        let (mut printed, mut line) = (BufReader::new(printed), Vec::new());
        while (&mut printed).take(MOST_AT_ONCE).read_until(b'\n', &mut line).await.is_ok_and(|read| read > 0) {
            let _ = to.send(String::from_utf8_lossy(&line).trim_end_matches(['\r', '\n']).to_owned());
            line.clear();
        }
    });
}

/// A command Icebow has started.
pub(super) struct CommandRun {
    line: String,
    child: Child,
    tree: Option<Tree>,
}

impl CommandRun {
    pub(super) fn start(line: &str, folder: &Path) -> Result<Self> {
        let mut command = in_shell(line);
        command.current_dir(folder).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let child = command.spawn().with_context(|| format!("Could not start `{line}`."))?;
        Ok(Self { line: line.to_owned(), tree: Tree::of(child.id()), child })
    }

    /// Sees it to its end, which comes at once when it is stopped or its time is up.
    pub(super) async fn follow(self, mut watching: Watching, name: String, timeout: Duration, on_done: Option<String>) {
        let Self { line, mut child, tree } = self;
        watching.print(&format!("$ {line}"));
        let (line_tx, mut lines) = unbounded_channel::<String>();
        hand_on(child.stdout.take(), &line_tx);
        hand_on(child.stderr.take(), &line_tx);
        drop(line_tx);
        let deadline = tokio::time::sleep(timeout);
        tokio::pin!(deadline);
        let mut last_said = Instant::now();
        let ended = loop {
            tokio::select! {
                () = watching.stopped() => return end(tree.as_ref(), &mut child).await,
                () = &mut deadline => {
                    end(tree.as_ref(), &mut child).await;
                    break None;
                }
                Some(line) = lines.recv() => {
                    watching.print(&line);
                    let line = line.trim();
                    if !line.is_empty() && last_said.elapsed() >= SAYS_AGAIN {
                        last_said = Instant::now();
                        watching.says(line.chars().take(80).collect());
                    }
                }
                status = child.wait() => {
                    let until = Instant::now() + LAST_WORDS;
                    while let Ok(Some(line)) = tokio::time::timeout_at(until, lines.recv()).await {
                        watching.print(&line);
                    }
                    if let Some(tree) = &tree {
                        tree.end_after_reap();
                    }
                    break Some(status.ok().and_then(|status| status.code()));
                }
            }
        };
        let timed_out = ended.is_none().then_some(timeout.as_secs());
        let (state, says) = match ended {
            None => (TaskState::Failed, format!("Timed out after {}s", timeout.as_secs())),
            Some(Some(0)) => (TaskState::Completed, "Exited 0".to_owned()),
            Some(Some(code)) => (TaskState::Failed, format!("Exited {code}")),
            Some(None) => (TaskState::Failed, "Ended".to_owned()),
        };
        let news = format_command_wakeup(&name, ended.flatten(), timed_out, &watching.tail(), on_done.as_deref());
        watching.end(state, says, Some(news));
    }
}

/// Ends a command with all it started.
async fn end(tree: Option<&Tree>, child: &mut Child) {
    if let Some(tree) = tree {
        tree.end();
    }
    let _ = child.kill().await;
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use icebow_proto::SessionId;

    use super::{
        super::under_way::{Listed, SessionWatches},
        *,
    };

    /// What the session is told once `line` ended, which is followed only `later`.
    async fn news_of(line: &str, later: Duration) -> String {
        let home = std::env::temp_dir().join(format!("icebow-watched-{}", std::process::id()));
        let watches = SessionWatches::kept_in(&home);
        let run = CommandRun::start(line, &std::env::temp_dir()).unwrap();
        let told = Arc::new(Mutex::new(None));
        let telling = told.clone();
        let listed = Listed { name: "It".into(), kind: "command", says: String::new() };
        let watching = watches.begin(&SessionId("w-1".into()), listed, move |news| {
            if news.is_some() {
                *telling.lock().unwrap() = news;
            }
        });
        tokio::time::sleep(later).await;
        run.follow(watching, "It".into(), Duration::from_secs(20), None).await;
        told.lock().unwrap().take().expect("its end is told")
    }

    #[tokio::test]
    async fn a_command_that_prints_what_is_no_text_is_followed_to_its_end() {
        let file = std::env::temp_dir().join(format!("icebow-no-text-{}.txt", std::process::id()));
        std::fs::write(&file, b"caf\xe9\n").unwrap();
        let (file, prints) = (file.to_string_lossy().into_owned(), if cfg!(windows) { "type" } else { "cat" });
        let waits = if cfg!(windows) { "ping -n 2 127.0.0.1 >NUL" } else { "sleep 1" };
        let line = format!("{prints} \"{file}\" && {waits} && echo more && echo done");
        let news = news_of(&line, Duration::ZERO).await;
        assert!(news.contains("succeeded") && news.contains("more") && news.contains("done"), "{news}");
        let _ = std::fs::remove_file(&file);
    }

    #[tokio::test]
    async fn what_a_command_says_last_is_told_however_soon_it_ends() {
        let line = if cfg!(windows) { "echo boom& exit 3" } else { "echo boom; exit 3" };
        for _ in 0..5 {
            let news = news_of(line, Duration::from_millis(300)).await;
            assert!(news.contains("failed (exit 3)") && news.contains("boom\n"), "{news}");
        }
    }

    #[tokio::test]
    async fn a_watched_command_keeps_its_quotes() {
        let line = if cfg!(windows) { r#"echo "two words""# } else { r#"echo '"two words"'"# };
        let output = in_shell(line).output().await.unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), r#""two words""#);
    }
}
