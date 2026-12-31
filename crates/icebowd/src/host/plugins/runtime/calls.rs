//! A call of a plugin, as the circuit breaker of its scope counts it.

use std::{sync::Mutex, time::Duration};

use super::{
    super::scope::{BreakerToken, EffectScope},
    subprocess::RpcCallError,
};
use crate::files::forge::ForgeCallError;

impl From<RpcCallError> for ForgeCallError {
    fn from(why: RpcCallError) -> Self {
        match why {
            RpcCallError::App(why) => Self::App(why),
            RpcCallError::Transport(why) if why.contains("timed out after") => Self::Timeout(why),
            RpcCallError::Transport(why) => Self::Transport(why),
        }
    }
}

/// RAII guard ensuring half-open probe flags are released if a call future is cancelled mid-flight.
pub(in crate::host::plugins) struct CallGuard<'a> {
    scope: &'a Mutex<EffectScope>,
    token: Option<BreakerToken>,
}

impl<'a> CallGuard<'a> {
    pub(in crate::host::plugins) fn acquire(scope: &'a Mutex<EffectScope>) -> Option<Self> {
        let tok = scope.lock().unwrap_or_else(|p| p.into_inner()).try_acquire_call()?;
        Some(Self { scope, token: Some(tok) })
    }

    /// Counts how the call went, `after` which the plugin gave its answer.
    pub(in crate::host::plugins) fn finish<T>(self, after: Duration, how: &Result<T, RpcCallError>) {
        let latency_ms = after.as_millis() as u64;
        match how {
            Ok(_) => self.finish_ok(latency_ms),
            Err(why) => self.finish_err(latency_ms, why),
        }
    }

    pub(in crate::host::plugins) fn finish_ok(mut self, latency_ms: u64) {
        if let Some(tok) = self.token.take() {
            self.scope.lock().unwrap_or_else(|p| p.into_inner()).record_ok(tok, latency_ms);
        }
    }

    pub(in crate::host::plugins) fn finish_err(mut self, latency_ms: u64, err: &RpcCallError) {
        if let Some(tok) = self.token.take() {
            let mut g = self.scope.lock().unwrap_or_else(|p| p.into_inner());
            match err {
                RpcCallError::App(msg) => g.record_app_err(tok, latency_ms, msg.clone()),
                RpcCallError::Transport(msg) => g.record_transport_err(tok, latency_ms, msg.clone()),
            }
        }
    }
}

impl Drop for CallGuard<'_> {
    fn drop(&mut self) {
        if let Some(tok) = self.token.take() {
            self.scope.lock().unwrap_or_else(|p| p.into_inner()).abort_call(tok);
        }
    }
}
