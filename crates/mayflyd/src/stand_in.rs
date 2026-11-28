//! Stands in where a host has no agent installed: it walks each turn through a few steps and
//! ends it, touching nothing. It says so, in the Work's own words.

use std::time::Duration;

use tokio::sync::mpsc::UnboundedReceiver;

use crate::agent::{Ask, Did};

const STEPS: [&str; 3] = ["Reading what you asked", "Looking for an agent on this host", "Finding none connected yet"];

/// One turn, taking `pace` over each step.
async fn turn(asked: &str, pace: Duration, did: &impl Fn(Did)) {
    for step in STEPS {
        tokio::time::sleep(pace).await;
        did(Did::Step(step.to_owned()));
    }
    tokio::time::sleep(pace).await;
    did(Did::Finished(format!(
        "Nothing was done: no agent is connected to this host yet. Mayfly heard: \u{201c}{asked}\u{201d}"
    )));
}

/// Takes turns until nobody asks any more.
pub(crate) async fn work(pace: Duration, mut asks: UnboundedReceiver<Ask>, did: impl Fn(u64, Did)) {
    let mut next = asks.recv().await;
    while let Some(ask) = next.take() {
        let Ask::Turn { turn: number, text } = ask else {
            next = asks.recv().await;
            continue;
        };
        let report = |what| did(number, what);
        tokio::select! {
            () = turn(&text, pace, &report) => next = asks.recv().await,
            // Whatever is asked while a turn runs ends it: a stop, or the next thing said.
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
