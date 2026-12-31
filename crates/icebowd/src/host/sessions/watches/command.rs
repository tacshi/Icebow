//! Running a command in the background and watching it to its end. Icebow starts it, so the person may
//! be asked first, as for one the agent runs in a shell of its own.

use std::{path::Path, process::Stdio, time::Duration};

use anyhow::{Context, Result};
use icebow_proto::TaskState;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, BufReader},
    process::{Child, Command},
    sync::mpsc::{UnboundedSender, unbounded_channel},
    time::Instant,
};

use super::{format_command_wakeup, under_way::Watching};
use crate::machine::terminals::Tree;

/// How often its last line is shown as how it goes.
const SAYS_AGAIN: Duration = Duration::from_secs(2);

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

/// Hands on each line of what a command prints.
fn hand_on(printed: Option<impl AsyncRead + Unpin + Send + 'static>, to: &UnboundedSender<String>) {
    let Some(printed) = printed else { return };
    let to = to.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(printed).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let _ = to.send(line);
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
                    while let Ok(line) = lines.try_recv() {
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
    use super::*;

    #[tokio::test]
    async fn a_watched_command_keeps_its_quotes() {
        let line = if cfg!(windows) { r#"echo "two words""# } else { r#"echo '"two words"'"# };
        let output = in_shell(line).output().await.unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), r#""two words""#);
    }
}
