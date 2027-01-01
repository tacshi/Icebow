//! Whom a host lets in, which it leaves to whoever runs it to say.

use std::{pin::Pin, sync::Arc};

use icebow_proto::DeviceId;

use crate::doors::{Hears, Says};

pub trait Gate: Send + Sync + 'static {
    fn trusts(&self, device: &DeviceId) -> bool;

    fn trust(&self, device: &DeviceId, name: &str) -> bool;

    fn speak(&self, device: DeviceId, hears: Hears, says: Says) -> Pin<Box<dyn Future<Output = ()> + Send>>;

    fn opens(&self, device: &DeviceId, port: u16) -> bool;

    fn peer_present(&self, _device: &DeviceId, _came: bool) {}

    fn allows_local_peer_pid(&self, _pid: u32) -> bool {
        true
    }
}

/// Says that a computer is present for as long as this is held.
pub(super) struct Present {
    gate: Arc<dyn Gate>,
    device: DeviceId,
}

impl Present {
    pub(super) fn say(gate: &Arc<dyn Gate>, device: DeviceId) -> Self {
        gate.peer_present(&device, true);
        Self { gate: Arc::clone(gate), device }
    }
}

impl Drop for Present {
    fn drop(&mut self) {
        self.gate.peer_present(&self.device, false);
    }
}
