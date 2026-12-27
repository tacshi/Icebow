//! Work that is done one at a time for each of the things it is done for, side by side otherwise.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use icebow_proto::SessionId;
use tokio::sync::OwnedMutexGuard;

#[derive(Default)]
pub(in crate::host) struct OneEach {
    going: Mutex<HashMap<SessionId, Arc<tokio::sync::Mutex<()>>>>,
}

impl OneEach {
    /// Waits for what else is done for `session`. What is done for it next waits until the answer is
    /// dropped.
    pub(in crate::host) async fn turn(&self, session: &SessionId) -> OwnedMutexGuard<()> {
        let turn = {
            let mut going = self.going.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            going.retain(|_, turn| Arc::strong_count(turn) > 1);
            going.entry(session.clone()).or_default().clone()
        };
        turn.lock_owned().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn one_waits_for_the_last_and_others_do_not() {
        let (each, one, other) = (OneEach::default(), SessionId("one".into()), SessionId("other".into()));
        let first = each.turn(&one).await;
        let mut second = Box::pin(each.turn(&one));
        let soon = std::time::Duration::from_millis(20);
        assert!(tokio::time::timeout(soon, &mut second).await.is_err());
        drop(each.turn(&other).await);
        drop(first);
        drop(second.await);
        drop(each.turn(&other).await);
        assert_eq!(each.going.lock().unwrap().len(), 1, "what is over is forgotten");
    }
}
