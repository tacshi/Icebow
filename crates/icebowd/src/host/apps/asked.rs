//! What this host asked of the apps connected to it, each answered by the number it was asked under.

use std::{
    collections::HashMap,
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use tokio::sync::oneshot;

pub(super) struct Asked<T> {
    next: AtomicU64,
    waiting: Mutex<HashMap<String, oneshot::Sender<T>>>,
}

impl<T> Default for Asked<T> {
    fn default() -> Self {
        Self { next: AtomicU64::new(1), waiting: Mutex::default() }
    }
}

struct Waiting<'a, T> {
    asked: &'a Asked<T>,
    id: String,
}

impl<T> Drop for Waiting<'_, T> {
    fn drop(&mut self) {
        self.asked.waiting().remove(&self.id);
    }
}

impl<T> Asked<T> {
    fn waiting(&self) -> MutexGuard<'_, HashMap<String, oneshot::Sender<T>>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Asks by `tell`, which is given the id to answer under, that starts with `of`. `None` when
    /// nobody answers `within` that long.
    pub(super) async fn ask(&self, of: &str, within: Duration, tell: impl FnOnce(String)) -> Option<T> {
        let id = format!("{of}{}", self.next.fetch_add(1, Ordering::Relaxed));
        let (answer, answered) = oneshot::channel();
        self.waiting().insert(id.clone(), answer);
        let _waiting = Waiting { asked: self, id: id.clone() };
        tell(id);
        tokio::time::timeout(within, answered).await.ok()?.ok()
    }

    /// Whether `id` was still waited for: only the first answer counts.
    pub(super) fn answer(&self, id: &str, with: T) -> bool {
        self.waiting().remove(id).is_some_and(|waiting| waiting.send(with).is_ok())
    }
}
