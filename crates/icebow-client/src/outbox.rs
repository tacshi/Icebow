//! What the person said that the host has not answered yet, kept across connections.
//!
//! Each message is given a `once` key when it is said. When a connection drops before the host
//! answers, a host that takes each key at most once (`Feature::SaidOnce`) is given the message again
//! on the next connection; a host that does not is not, and the message is given back to the person
//! as before. A message said while there is no connection waits here for the next one, for a while.

use std::{
    collections::hash_map::RandomState,
    hash::{BuildHasher, Hasher},
    sync::{Mutex, MutexGuard},
    time::Duration,
};

use web_time::Instant;

use icebow_proto::Call;

use crate::Said;

/// How long a message waits for a host to take it before it is given back to the person.
const PATIENCE: Duration = Duration::from_secs(120);

struct Unheard {
    id: u64,
    call: Call,
    said_at: Instant,
    written: Written,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Written {
    /// Not on the current connection: it is given on the next one.
    Not,
    /// Given to a host that takes it once, so it may be given again.
    Once,
    /// Given to a host that may take it twice, so it is not given again.
    Plainly,
}

pub(crate) struct Outbox {
    prefix: String,
    unheard: Mutex<Vec<Unheard>>,
}

impl Default for Outbox {
    fn default() -> Self {
        Self { prefix: random_prefix(), unheard: Mutex::new(Vec::new()) }
    }
}

impl Outbox {
    /// Keeps `call` as said with `id`, with a `once` key when it carries what was said.
    pub(crate) fn keep(&self, id: u64, call: Call) -> Call {
        let call = keyed(call, || format!("{}-{id}", self.prefix));
        self.lock().push(Unheard { id, call: call.clone(), said_at: Instant::now(), written: Written::Not });
        call
    }

    /// Gives the message `id`, or every message when none, that was not given on the current
    /// connection yet, with `give`; one `give` could not give waits for the next connection.
    ///
    /// Holds the outbox mutex across `give` (`outbox -> asked -> out` lock order) so `written`
    /// only transitions away from `Written::Not` once the frame is genuinely queued onto a live
    /// connection, preventing `dropped()` from discarding unsent messages during initial dial or
    /// sending duplicate wire IDs across reconnects.
    pub(crate) fn give(&self, id: Option<u64>, takes_once: bool, mut give: impl FnMut(u64, Call) -> bool) {
        let mut unheard = self.lock();
        for kept in unheard.iter_mut() {
            if kept.written != Written::Not {
                continue;
            }
            if id.is_some_and(|want| kept.id != want) {
                continue;
            }
            if give(kept.id, kept.call.clone()) {
                kept.written = written(&kept.call, takes_once);
            }
        }
    }

    #[cfg(test)]
    fn claim(&self, id: u64, takes_once: bool) -> Option<Call> {
        let mut out = None;
        self.give(Some(id), takes_once, |_, call| {
            out = Some(call);
            true
        });
        out
    }

    #[cfg(test)]
    fn claim_all(&self, takes_once: bool) -> Vec<(u64, Call)> {
        let collected = Mutex::new(Vec::new());
        self.give(None, takes_once, |id, call| {
            collected.lock().unwrap().push((id, call));
            true
        });
        collected.into_inner().unwrap()
    }

    /// The host answered the message `id`.
    pub(crate) fn answered(&self, id: u64) {
        self.lock().retain(|kept| kept.id != id);
    }

    /// The connection went. What a host that may take it twice was given is lost, and given back;
    /// the rest waits for the next connection, unless it has waited too long.
    pub(crate) fn dropped(&self) -> Vec<Said> {
        let now = Instant::now();
        let mut lost = Vec::new();
        self.lock().retain_mut(|kept| {
            if kept.written == Written::Plainly || now.duration_since(kept.said_at) >= PATIENCE {
                lost.push(Said(kept.id));
                return false;
            }
            kept.written = Written::Not;
            true
        });
        lost
    }

    /// Gives back everything: this client closes, or its host is no longer the one it was said to.
    pub(crate) fn clear(&self) -> Vec<Said> {
        self.lock().drain(..).map(|kept| Said(kept.id)).collect()
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Unheard>> {
        self.unheard.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn written(call: &Call, takes_once: bool) -> Written {
    if takes_once && once_of(call).is_some() { Written::Once } else { Written::Plainly }
}

fn once_of(call: &Call) -> Option<&str> {
    match call {
        Call::Send(said) | Call::Rewind { then: Some(said), .. } => said.once.as_deref(),
        _ => None,
    }
}

fn keyed(mut call: Call, key: impl FnOnce() -> String) -> Call {
    if let Call::Send(said) | Call::Rewind { then: Some(said), .. } = &mut call
        && said.once.is_none()
    {
        said.once = Some(key());
    }
    call
}

/// A prefix no other client is likely to make, so `once` keys of different clients never meet.
fn random_prefix() -> String {
    let half = || {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u128(
            web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).unwrap_or_default().as_nanos(),
        );
        #[cfg(not(target_arch = "wasm32"))]
        hasher.write_u32(std::process::id());
        // A browser has no processes, and no random hashers either.
        #[cfg(target_arch = "wasm32")]
        hasher.write_u64(js_sys::Math::random().to_bits());
        hasher.finish()
    };
    format!("{:016x}{:016x}", half(), half())
}

#[cfg(test)]
mod tests {
    use icebow_proto::{Saying, SessionId};

    use super::*;

    fn send(text: &str) -> Call {
        Call::Send(Saying { text: text.into(), ..Saying::default() })
    }

    #[test]
    fn what_is_said_gets_a_key_of_its_own_and_other_calls_none() {
        let outbox = Outbox::default();
        let (a, b) = (outbox.keep(1, send("a")), outbox.keep(2, send("b")));
        let (Some(a), Some(b)) = (once_of(&a), once_of(&b)) else { panic!("keys") };
        assert_ne!(a, b);
        let rewound = outbox.keep(
            3,
            Call::Rewind { session: SessionId("w1".into()), to: 2, then: Some(Saying::default()), files: false },
        );
        assert!(once_of(&rewound).is_some());
        assert!(once_of(&outbox.keep(4, Call::Devices {})).is_none());
        assert_ne!(Outbox::default().prefix, outbox.prefix);
    }

    #[test]
    fn a_message_is_given_once_per_connection() {
        let outbox = Outbox::default();
        outbox.keep(1, send("a"));
        assert!(outbox.claim(1, true).is_some());
        assert!(outbox.claim(1, true).is_none());
        assert!(outbox.claim_all(true).is_empty());
    }

    #[test]
    fn a_host_that_takes_it_once_is_given_it_again_after_a_drop() {
        let outbox = Outbox::default();
        let said = outbox.keep(1, send("a"));
        outbox.claim(1, true);
        assert!(outbox.dropped().is_empty());
        assert_eq!(outbox.claim_all(true), vec![(1, said)]);
    }

    #[test]
    fn a_host_that_may_take_it_twice_is_not_given_it_again() {
        let outbox = Outbox::default();
        outbox.keep(1, send("a"));
        outbox.claim(1, false);
        assert_eq!(outbox.dropped(), vec![Said(1)]);
        assert!(outbox.claim_all(true).is_empty());
    }

    #[test]
    fn a_message_said_with_no_connection_waits_for_the_next_one() {
        let outbox = Outbox::default();
        outbox.keep(1, send("a"));
        assert!(outbox.dropped().is_empty());
        assert_eq!(outbox.claim_all(false).len(), 1);
    }

    #[test]
    fn an_answered_message_is_forgotten_and_an_unsent_one_waits_across_failed_initial_dial() {
        let outbox = Outbox::default();
        outbox.keep(1, send("a"));
        outbox.keep(2, send("b"));
        // Message 1 sends, message 2 fails (`give` returns false before any connection exists, `takes_once = false`).
        outbox.give(Some(1), true, |_, _| true);
        outbox.give(Some(2), false, |_, _| false);
        outbox.answered(1);
        // A failed initial dial calling `dropped()` must NOT discard message 2!
        assert!(outbox.dropped().is_empty());
        assert_eq!(outbox.claim_all(true).into_iter().map(|(id, _)| id).collect::<Vec<_>>(), vec![2]);
    }

    #[test]
    fn a_message_that_waited_too_long_is_given_back() {
        let outbox = Outbox::default();
        outbox.keep(1, send("a"));
        outbox.lock()[0].said_at = Instant::now() - PATIENCE;
        assert_eq!(outbox.dropped(), vec![Said(1)]);
    }

    #[test]
    fn clearing_gives_everything_back() {
        let outbox = Outbox::default();
        outbox.keep(1, send("a"));
        outbox.keep(2, send("b"));
        assert_eq!(outbox.clear(), vec![Said(1), Said(2)]);
        assert!(outbox.claim_all(true).is_empty());
    }
}
