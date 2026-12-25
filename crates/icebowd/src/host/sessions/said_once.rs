//! What was said with a `once` key is taken at most once.
//!
//! A client that loses its connection before hearing the answer to a `sessions.send` cannot know
//! whether the host took it. It says it again with the same `once` key on its next connection, and
//! this answers the repeat with what the first one was answered, or with what it will be answered
//! when it is still being taken, instead of starting a second turn.

use std::{
    collections::HashMap,
    future::Future,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Result, anyhow};
use serde_json::Value;
use tokio::sync::watch;

/// How long an answer is remembered: far longer than a client keeps a message to say again.
const REMEMBERED: Duration = Duration::from_secs(15 * 60);
/// How many answers are remembered at most; the oldest are forgotten first.
const MOST: usize = 512;

type Answered = Option<Result<Value, String>>;

enum Kept {
    Taking(watch::Receiver<Answered>),
    Taken { answer: Result<Value, String>, at: Instant },
}

#[derive(Default)]
pub(crate) struct SaidOnce {
    kept: Arc<Mutex<HashMap<String, Kept>>>,
}

enum Turn {
    Take(watch::Sender<Answered>, watch::Receiver<Answered>),
    Wait(watch::Receiver<Answered>),
    Answered(Result<Value, String>),
}

impl SaidOnce {
    /// Takes what was said by running `take`, unless what was said with `once` was taken already.
    ///
    /// When `once` is present, `take` runs on a detached task so a client disconnecting mid-request
    /// (and aborting its connection's in-flight `JoinSet`) cannot drop `take` or erase `once` while
    /// non-cancellable work such as `spawn_blocking(sessions.send)` finishes creating the session.
    pub(crate) async fn take<F>(&self, once: Option<&str>, take: F) -> Result<Value>
    where
        F: Future<Output = Result<Value>> + Send + 'static,
    {
        let Some(once) = once.filter(|once| !once.is_empty()) else { return take.await };
        let mut answered = match self.turn(once) {
            Turn::Answered(answer) => return answer.map_err(|why| anyhow!(why)),
            Turn::Wait(answered) => answered,
            Turn::Take(tell, answered) => {
                let kept = Arc::clone(&self.kept);
                let key = once.to_owned();
                tokio::spawn(async move {
                    let mut forget = Forget { kept: Arc::clone(&kept), once: Some(key.clone()) };
                    let answer = take.await.map_err(|why| why.to_string());
                    forget.once = None;
                    kept.lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .insert(key, Kept::Taken { answer: answer.clone(), at: Instant::now() });
                    tell.send_replace(Some(answer));
                });
                answered
            }
        };
        let answer = answered
            .wait_for(Option::is_some)
            .await
            .map_err(|_| anyhow!("The host stopped taking that message. Send it again."))?
            .clone();
        answer.unwrap_or_else(|| Err("The host stopped taking that message.".into())).map_err(|why| anyhow!(why))
    }

    fn turn(&self, once: &str) -> Turn {
        let mut kept = self.lock();
        forget_old(&mut kept, Instant::now());
        match kept.get(once) {
            Some(Kept::Taken { answer, .. }) => Turn::Answered(answer.clone()),
            Some(Kept::Taking(answered)) => Turn::Wait(answered.clone()),
            None => {
                let (tell, answered) = watch::channel(None);
                kept.insert(once.to_owned(), Kept::Taking(answered.clone()));
                Turn::Take(tell, answered)
            }
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Kept>> {
        self.kept.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Forgets a message still being taken if its detached task unwinds before answering, so waiters
/// do not hang forever and a later retry can run afresh.
struct Forget {
    kept: Arc<Mutex<HashMap<String, Kept>>>,
    once: Option<String>,
}

impl Drop for Forget {
    fn drop(&mut self) {
        if let Some(once) = self.once.take() {
            self.kept.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&once);
        }
    }
}

fn forget_old(kept: &mut HashMap<String, Kept>, now: Instant) {
    kept.retain(|_, kept| match kept {
        Kept::Taken { at, .. } => now.duration_since(*at) < REMEMBERED,
        Kept::Taking(_) => true,
    });
    while kept.len() > MOST {
        let oldest = kept
            .iter()
            .filter_map(|(once, kept)| match kept {
                Kept::Taken { at, .. } => Some((once.clone(), *at)),
                Kept::Taking(_) => None,
            })
            .min_by_key(|(_, at)| *at);
        let Some((once, _)) = oldest else { break };
        kept.remove(&once);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use serde_json::json;

    use super::*;

    fn counted(times: &Arc<AtomicUsize>, answer: Result<Value>) -> impl Future<Output = Result<Value>> + use<> {
        let times = times.clone();
        async move {
            times.fetch_add(1, Ordering::SeqCst);
            answer
        }
    }

    #[tokio::test]
    async fn a_message_said_again_is_taken_once_and_answered_alike() {
        let said = SaidOnce::default();
        let times = Arc::new(AtomicUsize::new(0));
        let first = said.take(Some("k1"), counted(&times, Ok(json!({ "session": "w1" })))).await.unwrap();
        let again = said.take(Some("k1"), counted(&times, Ok(json!({ "session": "w2" })))).await.unwrap();
        assert_eq!(times.load(Ordering::SeqCst), 1);
        assert_eq!(first, again);
    }

    #[tokio::test]
    async fn a_refusal_is_remembered_too() {
        let said = SaidOnce::default();
        let times = Arc::new(AtomicUsize::new(0));
        let first = said.take(Some("k1"), counted(&times, Err(anyhow!("no")))).await.unwrap_err();
        let again = said.take(Some("k1"), counted(&times, Ok(Value::Null))).await.unwrap_err();
        assert_eq!(times.load(Ordering::SeqCst), 1);
        assert_eq!(first.to_string(), again.to_string());
    }

    #[tokio::test]
    async fn without_a_key_each_saying_is_taken() {
        let said = SaidOnce::default();
        let times = Arc::new(AtomicUsize::new(0));
        said.take(None, counted(&times, Ok(Value::Null))).await.unwrap();
        said.take(Some(""), counted(&times, Ok(Value::Null))).await.unwrap();
        assert_eq!(times.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_repeat_while_the_first_is_taken_waits_for_its_answer() {
        let said = Arc::new(SaidOnce::default());
        let (go, gate) = tokio::sync::oneshot::channel::<()>();
        let first = {
            let said = said.clone();
            tokio::spawn(async move {
                said.take(Some("k1"), async move {
                    let _ = gate.await;
                    Ok(json!({ "turn": 1 }))
                })
                .await
            })
        };
        tokio::task::yield_now().await;
        let times = Arc::new(AtomicUsize::new(0));
        let again = {
            let (said, times) = (said.clone(), times.clone());
            tokio::spawn(async move { said.take(Some("k1"), counted(&times, Ok(Value::Null))).await })
        };
        tokio::task::yield_now().await;
        go.send(()).unwrap();
        assert_eq!(first.await.unwrap().unwrap(), json!({ "turn": 1 }));
        assert_eq!(again.await.unwrap().unwrap(), json!({ "turn": 1 }));
        assert_eq!(times.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_caller_dropped_midway_does_not_cancel_taking_or_duplicate_on_retry() {
        let said = Arc::new(SaidOnce::default());
        let times = Arc::new(AtomicUsize::new(0));
        let (go, gate) = tokio::sync::oneshot::channel::<()>();
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();

        // First caller disconnects mid-flight (its future is dropped/aborted).
        {
            let times = times.clone();
            let first = said.take(Some("k1"), async move {
                let _ = gate.await;
                times.fetch_add(1, Ordering::SeqCst);
                let _ = done_tx.send(());
                Ok(json!({ "session": "w1" }))
            });
            let _ = tokio::time::timeout(Duration::from_millis(10), first).await;
        }

        // Release the in-flight work and wait for it to finish even though the first caller is gone.
        go.send(()).unwrap();
        done_rx.await.unwrap();

        // A retry with the same key must get the first call's answer instead of running a second time.
        let retry = said.take(Some("k1"), counted(&times, Ok(json!({ "session": "w2" })))).await.unwrap();
        assert_eq!(retry, json!({ "session": "w1" }));
        assert_eq!(times.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_retry_after_first_caller_drops_waits_for_the_same_in_flight_taking() {
        let said = Arc::new(SaidOnce::default());
        let times = Arc::new(AtomicUsize::new(0));
        let (go, gate) = tokio::sync::oneshot::channel::<()>();

        {
            let times = times.clone();
            let first = said.take(Some("k1"), async move {
                let _ = gate.await;
                times.fetch_add(1, Ordering::SeqCst);
                Ok(json!({ "session": "w1" }))
            });
            let _ = tokio::time::timeout(Duration::from_millis(10), first).await;
        }

        let again = {
            let (said, times) = (said.clone(), times.clone());
            tokio::spawn(async move { said.take(Some("k1"), counted(&times, Ok(json!({ "session": "w2" })))).await })
        };
        tokio::task::yield_now().await;
        go.send(()).unwrap();

        assert_eq!(again.await.unwrap().unwrap(), json!({ "session": "w1" }));
        assert_eq!(times.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_panicked_taking_is_forgotten_so_waiters_unblock_and_a_retry_can_run() {
        let said = SaidOnce::default();
        let err = said.take(Some("k1"), async { panic!("simulated crash") }).await.unwrap_err();
        assert!(err.to_string().contains("stopped taking"), "unexpected error: {err}");

        let times = Arc::new(AtomicUsize::new(0));
        let retry = said.take(Some("k1"), counted(&times, Ok(json!({ "session": "w2" })))).await.unwrap();
        assert_eq!(retry, json!({ "session": "w2" }));
        assert_eq!(times.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn old_and_surplus_answers_are_forgotten() {
        let now = Instant::now();
        let mut kept = HashMap::new();
        kept.insert("old".to_owned(), Kept::Taken { answer: Ok(Value::Null), at: now - REMEMBERED });
        for i in 0..MOST + 3 {
            kept.insert(
                format!("k{i}"),
                Kept::Taken {
                    answer: Ok(Value::Null),
                    at: now - Duration::from_secs(1) + Duration::from_millis(i as u64),
                },
            );
        }
        forget_old(&mut kept, now);
        assert_eq!(kept.len(), MOST);
        assert!(!kept.contains_key("old"));
        assert!(!kept.contains_key("k0") && kept.contains_key(&format!("k{}", MOST + 2)));
    }
}
