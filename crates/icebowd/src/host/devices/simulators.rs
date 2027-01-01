use std::{
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use anyhow::{Result, bail};
use icebow_proto::{Bytes, ClaimedDevice, Simulator, SimulatorId, SimulatorPicture, Touch};

use super::super::shared::{Change, Shared};
use crate::machine::simulators;

const EVERY_ACTIVE: Duration = Duration::from_secs(3);
const EVERY_IDLE_INITIAL: Duration = Duration::from_secs(4);
const EVERY_IDLE_MAX: Duration = Duration::from_secs(60);
/// How soon after a look the next may follow when a session went on, which may have started one. To look
/// runs a program or two, and a session goes on many times a second.
const AFTER_A_CHANGE: Duration = Duration::from_secs(10);

pub(in crate::host) struct Simulators {
    shared: Arc<Shared>,
    machine: simulators::Simulators,
    running: Mutex<Vec<Simulator>>,
}

impl Simulators {
    pub(in crate::host) fn new(shared: Arc<Shared>) -> Arc<Self> {
        let machine = simulators::Simulators::of_this_machine();
        Arc::new(Self { shared, machine, running: Mutex::new(Vec::new()) })
    }

    fn kept(&self) -> MutexGuard<'_, Vec<Simulator>> {
        self.running.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(in crate::host) fn running(&self) -> Vec<Simulator> {
        self.kept().clone()
    }

    pub(in crate::host) fn cached_name_of(&self, device: ClaimedDevice<'_>) -> Option<String> {
        self.machine.cached_name_of(device)
    }

    pub(in crate::host) async fn name_of(&self, device: ClaimedDevice<'_>) -> Option<String> {
        self.machine.name_of(device).await
    }

    pub(in crate::host) fn watch(self: &Arc<Self>) {
        let host = Arc::downgrade(self);
        let mut heard = self.shared.listen();
        tokio::spawn(async move {
            let mut idle_delay = EVERY_IDLE_INITIAL;
            loop {
                let Some(simulators) = host.upgrade() else { return };
                let has_running = simulators.look_around().await;
                drop(simulators);
                let delay = if has_running {
                    idle_delay = EVERY_IDLE_INITIAL;
                    EVERY_ACTIVE
                } else {
                    let d = idle_delay;
                    idle_delay = (idle_delay * 2).min(EVERY_IDLE_MAX);
                    d
                };
                let looked = tokio::time::Instant::now();
                let mut deadline = looked + delay;
                loop {
                    tokio::select! {
                        () = tokio::time::sleep_until(deadline) => break,
                        res = heard.recv() => match res {
                            Ok(Change::Shell(_)) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                                idle_delay = EVERY_IDLE_INITIAL;
                                deadline = deadline.min(looked + AFTER_A_CHANGE);
                            }
                            Ok(_) => {}
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                        }
                    }
                }
            }
        });
    }

    async fn look_around(&self) -> bool {
        let running = self.machine.running().await;
        let has_running = !running.is_empty();
        let changed = {
            let mut kept = self.kept();
            let changed = *kept != running;
            *kept = running;
            changed
        };
        if changed {
            self.shared.tell(Change::Simulators);
        }
        has_running
    }

    fn known(&self, simulator: &SimulatorId) -> Result<()> {
        if !self.kept().iter().any(|running| running.id == *simulator) {
            bail!("That simulator is no longer running.")
        }
        Ok(())
    }

    pub(in crate::host) async fn look(&self, simulator: &SimulatorId, width: u32) -> Result<SimulatorPicture> {
        self.known(simulator)?;
        self.machine.look(simulator, width).await
    }

    pub(in crate::host) async fn touch(&self, simulator: &SimulatorId, touch: Touch) -> Result<()> {
        self.known(simulator)?;
        self.machine.touch(simulator, touch).await
    }

    pub(in crate::host) async fn screenshot(&self, simulator: &SimulatorId) -> Result<Bytes> {
        self.known(simulator)?;
        self.machine.screenshot(simulator).await
    }
}
