//! Unbounded multi-producer, multi-consumer mailbox for the engine loop.
//!
//! Local patch for <https://github.com/longbridge/nsh/issues/9077>:
//! unlike `crossbeam_channel::unbounded`, blocking receives (`recv` and
//! `recv_deadline`) park directly on a `Condvar` without a `Backoff::snooze`
//! spin/yield preamble (`sched_yield` / `swtch_pri`), and return `Timeout`
//! immediately when `deadline` has already passed.

use std::{
    collections::VecDeque,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

/// Error returned by [`Sender::send`] when every [`Receiver`] has been dropped.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SendError<T>(pub(crate) T);

/// Error returned by [`Receiver::recv`] when every [`Sender`] has been dropped.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RecvError;

/// Error returned by [`Receiver::try_recv`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TryRecvError {
    Empty,
    Disconnected,
}

/// Error returned by [`Receiver::recv_deadline`].
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecvTimeoutError {
    Timeout,
    Disconnected,
}

struct State<T> {
    queue: VecDeque<T>,
    senders: usize,
    receivers: usize,
    #[cfg(not(target_arch = "wasm32"))]
    waiters: usize,
}

struct Inner<T> {
    state: Mutex<State<T>>,
    #[cfg(not(target_arch = "wasm32"))]
    cvar: Condvar,
    len: AtomicUsize,
}

/// Sending half of a [`mailbox`](self) channel.
pub(crate) struct Sender<T> {
    inner: Arc<Inner<T>>,
}

/// Receiving half of a [`mailbox`](self) channel.
pub(crate) struct Receiver<T> {
    inner: Arc<Inner<T>>,
}

/// Creates a new unbounded zero-spin mailbox channel.
pub(crate) fn unbounded<T>() -> (Sender<T>, Receiver<T>) {
    let inner = Arc::new(Inner {
        state: Mutex::new(State {
            queue: VecDeque::new(),
            senders: 1,
            receivers: 1,
            #[cfg(not(target_arch = "wasm32"))]
            waiters: 0,
        }),
        #[cfg(not(target_arch = "wasm32"))]
        cvar: Condvar::new(),
        len: AtomicUsize::new(0),
    });
    (Sender { inner: Arc::clone(&inner) }, Receiver { inner })
}

impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        let mut state = self.inner.state.lock().unwrap_or_else(|err| err.into_inner());
        state.senders += 1;
        drop(state);
        Sender { inner: Arc::clone(&self.inner) }
    }
}

impl<T> Drop for Sender<T> {
    fn drop(&mut self) {
        let mut state = self.inner.state.lock().unwrap_or_else(|err| err.into_inner());
        state.senders -= 1;
        #[cfg(not(target_arch = "wasm32"))]
        if state.senders == 0 && state.waiters > 0 {
            self.inner.cvar.notify_all();
        }
    }
}

impl<T> Clone for Receiver<T> {
    fn clone(&self) -> Self {
        let mut state = self.inner.state.lock().unwrap_or_else(|err| err.into_inner());
        state.receivers += 1;
        drop(state);
        Receiver { inner: Arc::clone(&self.inner) }
    }
}

impl<T> Drop for Receiver<T> {
    fn drop(&mut self) {
        let dropped = {
            let mut state = self.inner.state.lock().unwrap_or_else(|err| err.into_inner());
            state.receivers -= 1;
            if state.receivers == 0 {
                self.inner.len.store(0, Ordering::Release);
                Some(std::mem::take(&mut state.queue))
            } else {
                None
            }
        };
        // Drop queued values outside the mutex so a message owning a `Sender`
        // (or whose `Drop` touches this channel) cannot re-enter and deadlock.
        drop(dropped);
    }
}

impl<T> Sender<T> {
    /// Queues `message`, waking a parked receiver if one is waiting.
    pub(crate) fn send(&self, message: T) -> Result<(), SendError<T>> {
        let mut state = self.inner.state.lock().unwrap_or_else(|err| err.into_inner());
        if state.receivers == 0 {
            return Err(SendError(message));
        }
        state.queue.push_back(message);
        self.inner.len.store(state.queue.len(), Ordering::Release);
        #[cfg(not(target_arch = "wasm32"))]
        let notify = state.waiters > 0;
        drop(state);
        #[cfg(not(target_arch = "wasm32"))]
        if notify {
            self.inner.cvar.notify_one();
        }
        Ok(())
    }

    /// Whether `self` and `other` send to the same channel.
    pub(crate) fn same_channel(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }
}

impl<T> Receiver<T> {
    /// Number of queued messages.
    pub(crate) fn len(&self) -> usize {
        self.inner.len.load(Ordering::Acquire)
    }

    /// Whether no messages are currently queued.
    pub(crate) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Receives a queued message without blocking.
    pub(crate) fn try_recv(&self) -> Result<T, TryRecvError> {
        let mut state = self.inner.state.lock().unwrap_or_else(|err| err.into_inner());
        if let Some(message) = state.queue.pop_front() {
            self.inner.len.store(state.queue.len(), Ordering::Release);
            Ok(message)
        } else if state.senders == 0 {
            Err(TryRecvError::Disconnected)
        } else {
            Err(TryRecvError::Empty)
        }
    }

    /// Drains all currently queued messages without blocking.
    pub(crate) fn try_iter(&self) -> TryIter<'_, T> {
        TryIter { rx: self }
    }

    /// Blocks on the condvar until a message arrives or all senders drop.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn recv(&self) -> Result<T, RecvError> {
        let mut state = self.inner.state.lock().unwrap_or_else(|err| err.into_inner());
        loop {
            if let Some(message) = state.queue.pop_front() {
                self.inner.len.store(state.queue.len(), Ordering::Release);
                return Ok(message);
            }
            if state.senders == 0 {
                return Err(RecvError);
            }
            state.waiters += 1;
            state = self.inner.cvar.wait(state).unwrap_or_else(|err| err.into_inner());
            state.waiters -= 1;
        }
    }

    /// Blocks on the condvar until a message arrives, `deadline` elapses, or
    /// all senders drop.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn recv_deadline(&self, deadline: std::time::Instant) -> Result<T, RecvTimeoutError> {
        let mut state = self.inner.state.lock().unwrap_or_else(|err| err.into_inner());
        loop {
            if let Some(message) = state.queue.pop_front() {
                self.inner.len.store(state.queue.len(), Ordering::Release);
                return Ok(message);
            }
            if state.senders == 0 {
                return Err(RecvTimeoutError::Disconnected);
            }
            let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) else {
                return Err(RecvTimeoutError::Timeout);
            };
            if remaining.is_zero() {
                return Err(RecvTimeoutError::Timeout);
            }
            state.waiters += 1;
            let (next, _) = self.inner.cvar.wait_timeout(state, remaining).unwrap_or_else(|err| err.into_inner());
            state = next;
            state.waiters -= 1;
        }
    }
}

/// Non-blocking iterator over queued messages.
pub(crate) struct TryIter<'a, T> {
    rx: &'a Receiver<T>,
}

impl<T> Iterator for TryIter<'_, T> {
    type Item = T;

    fn next(&mut self) -> Option<T> {
        self.rx.try_recv().ok()
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn fifo_and_counts() {
        let (tx, rx) = unbounded();
        assert!(rx.is_empty());
        assert_eq!(rx.len(), 0);
        tx.send(1).unwrap();
        tx.send(2).unwrap();
        assert_eq!(rx.len(), 2);
        assert_eq!(rx.try_recv(), Ok(1));
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), vec![2]);
        assert!(rx.is_empty());
        assert_eq!(rx.try_recv(), Err(TryRecvError::Empty));
    }

    #[test]
    fn past_deadline_returns_timeout_immediately() {
        let (_tx, rx) = unbounded::<u32>();
        let past = Instant::now() - Duration::from_secs(1);
        assert_eq!(rx.recv_deadline(past), Err(RecvTimeoutError::Timeout));
    }

    #[test]
    fn recv_wakes_on_send_and_disconnect() {
        let (tx, rx) = unbounded();
        let tx2 = tx.clone();
        assert!(tx.same_channel(&tx2));
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(5));
            tx2.send(42).unwrap();
        });
        assert_eq!(rx.recv_deadline(Instant::now() + Duration::from_secs(2)), Ok(42));
        handle.join().unwrap();
        drop(tx);
        assert_eq!(rx.recv(), Err(RecvError));
    }

    #[test]
    fn send_fails_after_all_receivers_drop() {
        let (tx, rx) = unbounded();
        let rx2 = rx.clone();
        drop(rx);
        tx.send(7).unwrap();
        drop(rx2);
        assert_eq!(tx.send(8), Err(SendError(8)));
    }

    #[test]
    fn dropping_last_receiver_does_not_deadlock_when_queued_message_owns_sender() {
        struct OwnsSender(#[allow(dead_code)] Option<Sender<OwnsSender>>);
        let (tx, rx) = unbounded::<OwnsSender>();
        assert!(tx.send(OwnsSender(Some(tx.clone()))).is_ok());
        drop(tx);
        drop(rx);
    }
}
