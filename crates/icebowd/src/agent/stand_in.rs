use std::time::Duration;

use tokio::sync::mpsc::UnboundedReceiver;

use super::{Ask, Did};

const STEPS: [&str; 3] = ["Reading what you asked", "Looking for an agent on this host", "Finding none connected yet"];

async fn turn(asked: &str, pace: Duration, did: &impl Fn(Did)) {
    for step in STEPS {
        tokio::time::sleep(pace).await;
        did(Did::Step { text: step.to_owned(), detail: None, update: false });
    }
    tokio::time::sleep(pace).await;
    did(Did::Finished(format!(
        "Nothing was done: no agent is connected to this host yet. Icebow heard: \u{201c}{asked}\u{201d}"
    )));
}

pub(super) async fn run(pace: Duration, mut asks: UnboundedReceiver<Ask>, did: impl Fn(u64, Did)) {
    let mut next = asks.recv().await;
    while let Some(ask) = next.take() {
        let Ask::Turn { turn: number, text, .. } = ask else {
            match ask {
                Ask::Rewind { turn, operation, .. } => {
                    did(turn, Did::Rewound { operation, outcome: Err("The session's agent is unavailable.".into()) });
                }
                Ask::Compact { turn, compaction_id, .. } => {
                    did(
                        turn,
                        Did::Compaction(super::CompactionEvent {
                            id: compaction_id,
                            status: icebow_proto::CompactionStatus::Failed,
                            trigger: icebow_proto::CompactionTrigger::Manual,
                            summary: String::new(),
                            error: Some("No agent is connected to this host yet.".into()),
                        }),
                    );
                    did(turn, Did::CompactionDone { handoff: false });
                }
                _ => {}
            }
            next = asks.recv().await;
            continue;
        };
        let report = |what| did(number, what);
        let mut pending: Option<Ask> = None;
        let run_turn = turn(&text, pace, &report);
        tokio::pin!(run_turn);
        loop {
            tokio::select! {
                () = &mut run_turn => break,
                asked = asks.recv() => match asked {
                    None | Some(Ask::Stop) => {
                        report(Did::Stopped);
                        break;
                    }
                    Some(other) => {
                        pending = Some(other);
                    }
                },
            }
        }
        next = match pending {
            Some(ask) => Some(ask),
            None => asks.recv().await,
        };
    }
}
