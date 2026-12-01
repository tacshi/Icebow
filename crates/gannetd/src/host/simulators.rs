use std::{
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use anyhow::{Result, bail};
use gannet_proto::{Simulator, SimulatorId, SimulatorPicture, Touch};

use super::shared::{Change, Shared};
use crate::machine::simulators;

const EVERY: Duration = Duration::from_secs(2);

pub(super) struct Simulators {
    shared: Arc<Shared>,
    machine: simulators::Simulators,
    running: Mutex<Vec<Simulator>>,
}

impl Simulators {
    pub(super) fn new(shared: Arc<Shared>) -> Arc<Self> {
        let machine = simulators::Simulators::of_this_machine();
        Arc::new(Self { shared, machine, running: Mutex::new(Vec::new()) })
    }

    fn kept(&self) -> MutexGuard<'_, Vec<Simulator>> {
        self.running.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(super) fn running(&self) -> Vec<Simulator> {
        self.kept().clone()
    }

    pub(super) fn watch(self: &Arc<Self>) {
        let host = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let Some(simulators) = host.upgrade() else { return };
                simulators.look_around().await;
                drop(simulators);
                tokio::time::sleep(EVERY).await;
            }
        });
    }

    async fn look_around(&self) {
        let running = self.machine.running().await;
        let changed = {
            let mut kept = self.kept();
            let changed = *kept != running;
            *kept = running;
            changed
        };
        if changed {
            self.shared.tell(Change::Simulators);
        }
    }

    fn known(&self, simulator: &SimulatorId) -> Result<()> {
        if !self.kept().iter().any(|running| running.id == *simulator) {
            bail!("That simulator is no longer running.")
        }
        Ok(())
    }

    pub(super) async fn look(&self, simulator: &SimulatorId, width: u32) -> Result<SimulatorPicture> {
        self.known(simulator)?;
        self.machine.look(simulator, width).await
    }

    pub(super) async fn touch(&self, simulator: &SimulatorId, touch: Touch) -> Result<()> {
        self.known(simulator)?;
        self.machine.touch(simulator, touch).await
    }
}
