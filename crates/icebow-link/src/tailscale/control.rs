//! What a running `icebow-tsnet` is asked, over the pipe that it alone reads: a line of JSON for each
//! thing, which it answers with a line in turn. It tells of its status in lines between those.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    sync::{mpsc, oneshot},
};

use super::raw::{RawPeer, RawStatus};

/// How long an answer may take.
const ANSWERS: Duration = Duration::from_secs(15);

#[derive(Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(super) enum Ask {
    Start {
        state_dir: String,
        hostname: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        control_url: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        auth_key: Option<String>,
        dial_listen: String,
        dial_token: String,
        icebow_port: u16,
    },
    Listen {
        port: u16,
        forward_addr: String,
        forward_token: String,
    },
    Unlisten,
    SetAllowedTargets {
        allowed_targets: Vec<String>,
    },
    SetDeniedPids {
        denied_pids: Vec<u32>,
    },
    Peers,
    NetworkChange,
    Logout,
    Stop,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct Answer {
    id: u64,
    event: String,
    ok: bool,
    error: String,
    pub(super) dial_addr: String,
    status: Option<RawStatus>,
    pub(super) peers: Vec<RawPeer>,
}

/// An open pipe.
struct Pipe {
    lines: mpsc::UnboundedSender<Vec<u8>>,
    asked: HashMap<u64, oneshot::Sender<Answer>>,
    last: u64,
}

/// An end to ask from. Each thing is asked at once, without waiting for what was asked before.
#[derive(Clone)]
pub(super) struct Control(Arc<Mutex<Option<Pipe>>>);

/// Takes back what is asked when nobody waits for the answer any more.
struct Asked(Control, u64);

impl Drop for Asked {
    fn drop(&mut self) {
        if let Some(pipe) = &mut *self.0.lock() {
            pipe.asked.remove(&self.1);
        }
    }
}

impl Control {
    /// Opens the pipe to the program that reads `stdin` and writes `stdout`, and gives what there is to run
    /// for it. That ends with the program, and says then whether it did so unasked, before [`Self::close`].
    pub(super) fn over(
        mut stdin: impl AsyncWrite + Unpin + Send + 'static,
        stdout: impl AsyncRead + Unpin + Send + 'static,
        tell: impl Fn(RawStatus) + Send + 'static,
    ) -> (Self, impl Future<Output = bool> + Send + 'static) {
        let (lines, mut to_say) = mpsc::unbounded_channel::<Vec<u8>>();
        let control = Self(Arc::new(Mutex::new(Some(Pipe { lines, asked: HashMap::new(), last: 0 }))));
        let says = async move {
            while let Some(line) = to_say.recv().await {
                if stdin.write_all(&line).await.is_err() || stdin.flush().await.is_err() {
                    return;
                }
            }
        };
        let here = control.clone();
        let hears = async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(answer) = serde_json::from_str::<Answer>(&line) else { continue };
                if answer.event == "status" {
                    answer.status.into_iter().for_each(&tell);
                } else if let Some(asks) = here.lock().as_mut().and_then(|pipe| pipe.asked.remove(&answer.id)) {
                    let _ = asks.send(answer);
                }
            }
            // Whoever waits for an answer hears now that there is none.
            here.lock().take().is_some()
        };
        let runs = async move {
            let says = async {
                says.await;
                // The program is told by this that nothing more comes, and ends.
                std::future::pending().await
            };
            tokio::select! {
                unasked = hears => unasked,
                never = says => never,
            }
        };
        (control, runs)
    }

    fn lock(&self) -> MutexGuard<'_, Option<Pipe>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Has the program end once it has read what it was asked.
    pub(super) fn close(&self) {
        self.lock().take();
    }

    /// Asks at once. What this gives is the wait for the answer.
    pub(super) fn ask(&self, ask: &Ask) -> impl Future<Output = Result<Answer>> + Send + use<> {
        let asked = self.say(ask);
        async move {
            let (op, answer, _asked) = asked?;
            let answer = tokio::time::timeout(ANSWERS, answer)
                .await
                .context("timed out waiting for icebow-tsnet")?
                .context("icebow-tsnet exited while handling command")?;
            ensure!(answer.ok, "icebow-tsnet {op} failed: {}", answer.error);
            Ok(answer)
        }
    }

    fn say(&self, ask: &Ask) -> Result<(String, oneshot::Receiver<Answer>, Asked)> {
        let mut line = serde_json::to_value(ask)?;
        let op = line["op"].as_str().unwrap_or_default().to_owned();
        let mut pipe = self.lock();
        let pipe = pipe.as_mut().context("built-in Tailscale is not running")?;
        pipe.last += 1;
        line["id"] = pipe.last.into();
        let mut line = line.to_string().into_bytes();
        line.push(b'\n');
        let (answers, answer) = oneshot::channel();
        pipe.asked.insert(pipe.last, answers);
        // Where it does not read any more, it ends, and that is heard instead of an answer.
        let _ = pipe.lines.send(line);
        Ok((op, answer, Asked(self.clone(), pipe.last)))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use tokio::io::{DuplexStream, Lines};

    use super::*;

    /// The program's end of a pipe.
    struct Program {
        hears: Lines<BufReader<DuplexStream>>,
        says: DuplexStream,
    }

    impl Program {
        async fn asked(&mut self) -> Value {
            serde_json::from_str(&self.hears.next_line().await.unwrap().expect("something is asked")).unwrap()
        }

        async fn answer(&mut self, asked: &Value, answer: Value) {
            let mut line = answer;
            line["id"] = asked["id"].clone();
            self.says.write_all(format!("{line}\n").as_bytes()).await.unwrap();
        }
    }

    fn running() -> (Control, Program, tokio::task::JoinHandle<bool>) {
        // Each way is a pipe of its own, so that either end of one closes it by itself.
        let ((stdin, hears), (stdout, says)) = (tokio::io::duplex(1024), tokio::io::duplex(1024));
        let (control, runs) = Control::over(stdin, stdout, |_| {});
        (control, Program { hears: BufReader::new(hears).lines(), says }, tokio::spawn(runs))
    }

    fn waiting(control: &Control) -> usize {
        control.lock().as_ref().map_or(0, |pipe| pipe.asked.len())
    }

    #[tokio::test(start_paused = true)]
    async fn what_nobody_waits_for_any_more_is_forgotten_and_breaks_no_later_line() {
        let (control, mut program, _runs) = running();
        let late = control.ask(&Ask::Peers).await.err().expect("nobody answers").to_string();
        assert!(late.contains("timed out"), "{late}");
        // Longer than the pipe holds, so that it is given up on with half of it said.
        let allowed_targets = vec!["100.99.42.90:443".to_owned(); 200];
        let long = control.ask(&Ask::SetAllowedTargets { allowed_targets });
        assert!(tokio::time::timeout(Duration::from_millis(10), long).await.is_err());
        assert_eq!(waiting(&control), 0);

        let peers = tokio::spawn(control.ask(&Ask::Peers));
        assert_eq!(program.asked().await["op"], "peers");
        assert_eq!(program.asked().await["allowed_targets"].as_array().unwrap().len(), 200);
        let asked = program.asked().await;
        program.answer(&asked, json!({ "ok": true, "peers": [{ "hostname": "studio" }] })).await;
        assert_eq!(peers.await.unwrap().unwrap().peers.len(), 1);
    }

    #[tokio::test]
    async fn answers_find_who_asked_in_any_order_and_a_failure_says_what_failed() {
        let (control, mut program, _runs) = running();
        let (first, second) = (control.ask(&Ask::Peers), control.ask(&Ask::Unlisten));
        let (peers, unlisten) = (program.asked().await, program.asked().await);
        program.answer(&unlisten, json!({ "ok": true })).await;
        program.answer(&peers, json!({ "ok": false, "error": "no netmap yet" })).await;
        second.await.unwrap();
        assert_eq!(first.await.err().unwrap().to_string(), "icebow-tsnet peers failed: no netmap yet");
    }

    #[tokio::test]
    async fn a_program_that_ends_is_waited_for_no_longer() {
        let (control, program, runs) = running();
        let peers = control.ask(&Ask::Peers);
        drop(program);
        assert!(runs.await.unwrap(), "it ended unasked");
        assert!(peers.await.is_err() && control.ask(&Ask::Peers).await.is_err());

        let (control, mut program, runs) = running();
        control.close();
        assert_eq!(program.hears.next_line().await.unwrap(), None, "it hears that nothing more comes");
        drop(program);
        assert!(!runs.await.unwrap(), "it was told to end");
    }
}
