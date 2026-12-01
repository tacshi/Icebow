use std::time::Duration;

use tokio::sync::mpsc::UnboundedReceiver;

use super::{Ask, Did};

const STEPS: [&str; 3] = ["Reading what you asked", "Looking for an agent on this host", "Finding none connected yet"];

async fn turn(asked: &str, pace: Duration, did: &impl Fn(Did)) {
    for step in STEPS {
        tokio::time::sleep(pace).await;
        did(Did::Step(step.to_owned()));
    }
    tokio::time::sleep(pace).await;
    did(Did::Finished(format!(
        "Nothing was done: no agent is connected to this host yet. Gannet heard: \u{201c}{asked}\u{201d}"
    )));
}

pub(super) async fn run(pace: Duration, mut asks: UnboundedReceiver<Ask>, did: impl Fn(u64, Did)) {
    let mut next = asks.recv().await;
    while let Some(ask) = next.take() {
        let Ask::Turn { turn: number, text, .. } = ask else {
            if let Ask::Rewind { turn, operation, .. } = ask {
                did(turn, Did::Rewound { operation, outcome: Err("The session's agent is unavailable.".into()) });
            }
            next = asks.recv().await;
            continue;
        };
        let report = |what| did(number, what);
        tokio::select! {
            () = turn(&text, pace, &report) => next = asks.recv().await,
            asked = asks.recv() => {
                report(Did::Stopped);
                next = asked.filter(|ask| *ask != Ask::Stop);
                if next.is_none() {
                    next = asks.recv().await;
                }
            }
        }
    }
}
