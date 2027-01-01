//! The terminals that one client follows, and what they write for it.

use std::{collections::HashMap, sync::Arc};

use anyhow::Result;
use icebow_proto::{Bytes, DeviceId, Frame, Shell, TerminalId};
use tokio::{
    sync::{broadcast, mpsc},
    task::JoinHandle,
};

use crate::machine::terminals::{Out, Terminals};

const SENT_AT_ONCE: usize = 256 * 1024;
const OUTPUT_QUEUE: usize = 32;

pub(super) struct Following {
    output: mpsc::Sender<Frame>,
    heard: mpsc::Receiver<Frame>,
    tasks: HashMap<TerminalId, JoinHandle<()>>,
}

impl Default for Following {
    fn default() -> Self {
        let (output, heard) = mpsc::channel(OUTPUT_QUEUE);
        Self { output, heard, tasks: HashMap::new() }
    }
}

impl Drop for Following {
    fn drop(&mut self) {
        self.tasks.values().for_each(JoinHandle::abort);
    }
}

impl Following {
    /// Where something else may put what is to be sent with what they write.
    pub(super) fn output(&self) -> mpsc::Sender<Frame> {
        self.output.clone()
    }

    /// Follows terminal `id` for the connection from `device` (`None`: this computer's own screen):
    /// its output, and what its programs copy for that device.
    pub(super) fn follow(&mut self, terminals: Arc<Terminals>, id: TerminalId, device: Option<DeviceId>) -> Result<()> {
        let Ok(mut watch) = terminals.watch(&id) else { return Ok(()) };
        let output = self.output.clone();
        let task = tokio::spawn({
            let id = id.clone();
            async move {
                let frame = |data, fresh| Frame::Output { terminal: id.clone(), data: Bytes(data), fresh };
                if output.send(frame(std::mem::take(&mut watch.replay), true)).await.is_err() {
                    return;
                }
                let mut held = None;
                loop {
                    let heard = match held.take() {
                        Some(out) => Ok(out),
                        None => watch.heard.recv().await,
                    };
                    let mut data = match heard {
                        Ok(Out::Data(data)) => data.to_vec(),
                        Ok(Out::Copied { text, to }) => {
                            let copied = Frame::Copied { terminal: id.clone(), text: text.to_string() };
                            if to == device && output.send(copied).await.is_err() {
                                return;
                            }
                            continue;
                        }
                        Ok(Out::Ended) => continue,
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            let Ok(again) = terminals.watch(&id) else { return };
                            watch = again;
                            if output.send(frame(std::mem::take(&mut watch.replay), true)).await.is_err() {
                                return;
                            }
                            continue;
                        }
                        Err(broadcast::error::RecvError::Closed) => return,
                    };
                    while data.len() < SENT_AT_ONCE {
                        match watch.heard.try_recv() {
                            Ok(Out::Data(more)) => data.extend_from_slice(&more),
                            Ok(other) => {
                                held = Some(other);
                                break;
                            }
                            Err(_) => break,
                        }
                    }
                    match output.try_send(frame(data, false)) {
                        Ok(()) => {}
                        Err(mpsc::error::TrySendError::Full(_)) => {
                            let Ok(again) = terminals.watch(&id) else { return };
                            watch = again;
                            if output.send(frame(std::mem::take(&mut watch.replay), true)).await.is_err() {
                                return;
                            }
                        }
                        Err(mpsc::error::TrySendError::Closed(_)) => return,
                    }
                }
            }
        });
        if let Some(before) = self.tasks.insert(id, task) {
            before.abort();
        }
        Ok(())
    }

    /// What there is to send next of them.
    pub(super) async fn next(&mut self) -> Option<Frame> {
        self.heard.recv().await
    }

    pub(super) fn stop(&mut self, id: &TerminalId) {
        if let Some(task) = self.tasks.remove(id) {
            task.abort();
        }
    }

    pub(super) fn forget_closed(&mut self, open: &[Shell]) {
        self.tasks.retain(|id, task| {
            let kept = open.iter().any(|shell| &shell.id == id);
            if !kept {
                task.abort();
            }
            kept
        });
    }
}
