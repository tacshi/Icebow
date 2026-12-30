mod android;
#[cfg(target_os = "macos")]
mod ios;
mod picture;

use std::{
    sync::{Mutex, MutexGuard},
    time::Duration,
};

use anyhow::{Result, bail};
use icebow_proto::{Bytes, ClaimedDevice, Simulator, SimulatorId, SimulatorPicture, Spot, Touch};

use self::{android::Android, ios::Ios, picture::Rgb};

const MIN_HOLD_MS: u32 = 100;
const MAX_HOLD_MS: u32 = 10_000;
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

fn hold_duration(duration_ms: u32) -> Duration {
    Duration::from_millis(u64::from(duration_ms.clamp(MIN_HOLD_MS, MAX_HOLD_MS)))
}

pub(crate) struct Simulators {
    android: Android,
    ios: Ios,
}

enum Reached<'a> {
    Android(&'a str),
    Ios(&'a str),
}

fn reached(simulator: &SimulatorId) -> Result<Reached<'_>> {
    let id = simulator.0.as_str();
    if let Some(serial) = id.strip_prefix(android::PREFIX) {
        return Ok(Reached::Android(serial));
    }
    if let Some(udid) = id.strip_prefix(ios::PREFIX) {
        return Ok(Reached::Ios(udid));
    }
    bail!("Icebow shows Android\u{2019}s emulators and iOS\u{2019}s simulators, and not yet that one.")
}

fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn point(at: Spot, (width, height): (u32, u32)) -> (u32, u32) {
    let along = |share: f64, whole: u32| (share.clamp(0.0, 1.0) * f64::from(whole.saturating_sub(1))).round() as u32;
    (along(at.x, width), along(at.y, height))
}

impl Simulators {
    pub(crate) fn of_this_machine() -> Self {
        Self { android: Android::of_this_machine(), ios: Ios::of_this_machine() }
    }

    pub(crate) async fn running(&self) -> Vec<Simulator> {
        let mut running = self.android.running().await;
        running.extend(self.ios.running().await);
        running
    }

    pub(crate) fn cached_name_of(&self, device: ClaimedDevice<'_>) -> Option<String> {
        match device {
            ClaimedDevice::SimulatorUdid(udid) => self.ios.cached_name_of(udid),
            ClaimedDevice::AndroidEmulator(serial) => self.android.cached_name_of(serial),
        }
    }

    pub(crate) async fn name_of(&self, device: ClaimedDevice<'_>) -> Option<String> {
        match device {
            ClaimedDevice::SimulatorUdid(udid) => self.ios.name_of(udid).await,
            ClaimedDevice::AndroidEmulator(serial) => self.android.name_of(serial).await,
        }
    }

    pub(crate) async fn look(&self, simulator: &SimulatorId, width: u32) -> Result<SimulatorPicture> {
        let whole = match reached(simulator)? {
            Reached::Android(serial) => self.android.look(serial).await?,
            Reached::Ios(udid) => self.ios.look(udid).await?,
        };
        let (jpeg, width, height) = tokio::task::spawn_blocking(move || shown(&whole, width)).await??;
        Ok(SimulatorPicture { simulator: simulator.clone(), jpeg: Bytes(jpeg), width, height })
    }

    pub(crate) async fn touch(&self, simulator: &SimulatorId, touch: Touch) -> Result<()> {
        match reached(simulator)? {
            Reached::Android(serial) => self.android.touch(serial, touch).await,
            Reached::Ios(udid) => self.ios.touch(udid, touch).await,
        }
    }

    /// The whole screen of `simulator` as a PNG, as sharp as it is there.
    pub(crate) async fn screenshot(&self, simulator: &SimulatorId) -> Result<Bytes> {
        let png = match reached(simulator)? {
            Reached::Android(serial) => self.android.screenshot(serial).await?,
            Reached::Ios(udid) => self.ios.screenshot(udid).await?,
        };
        if !png.starts_with(PNG) {
            bail!("The simulator gave no picture of its screen.")
        }
        Ok(Bytes(png))
    }
}

fn shown(whole: &Rgb, width: u32) -> Result<(Vec<u8>, u32, u32)> {
    let shown = whole.scaled(width);
    shown.jpeg().map(|jpeg| (jpeg, shown.width, shown.height))
}

#[cfg(not(target_os = "macos"))]
mod ios {
    use anyhow::{Result, bail};
    use icebow_proto::{Simulator, Touch};

    use super::picture::Rgb;

    pub(super) const PREFIX: &str = "ios:";
    const ON_A_MAC: &str = "iOS simulators run on a Mac, and this host is not one.";

    pub(super) struct Ios;

    impl Ios {
        pub(super) fn of_this_machine() -> Self {
            Self
        }

        pub(super) async fn running(&self) -> Vec<Simulator> {
            Vec::new()
        }

        pub(super) fn cached_name_of(&self, _: &str) -> Option<String> {
            None
        }

        pub(super) async fn name_of(&self, _: &str) -> Option<String> {
            None
        }

        pub(super) async fn look(&self, _: &str) -> Result<Rgb> {
            bail!(ON_A_MAC)
        }

        pub(super) async fn touch(&self, _: &str, _: Touch) -> Result<()> {
            bail!(ON_A_MAC)
        }

        pub(super) async fn screenshot(&self, _: &str) -> Result<Vec<u8>> {
            bail!(ON_A_MAC)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{android::tests::fake_adb, *};

    #[tokio::test]
    async fn a_look_is_a_jpeg_no_wider_than_asked() {
        let adb = fake_adb("", "", android::tests::screen(40, 80)).await;
        let simulators = Simulators { android: Android::at(adb.port), ios: Ios::of_this_machine() };
        let pixel = SimulatorId("android:emulator-5554".into());
        let picture = simulators.look(&pixel, 20).await.unwrap();
        assert_eq!((picture.simulator, picture.width, picture.height), (pixel, 20, 40));
        assert_eq!(&picture.jpeg.0[..2], &[0xff, 0xd8]);
    }

    #[tokio::test]
    async fn a_simulator_of_a_system_icebow_does_not_know_is_reached_through_nothing() {
        let adb = fake_adb("", "", Vec::new()).await;
        let simulators = Simulators { android: Android::at(adb.port), ios: Ios::of_this_machine() };
        let other = SimulatorId("harmony:5A3C9F0E".into());
        assert!(simulators.look(&other, 400).await.unwrap_err().to_string().contains("not yet"));
        let tap = Touch::Tap { at: Spot { x: 0.5, y: 0.5 } };
        assert!(simulators.touch(&other, tap).await.is_err());
        assert!(adb.asked.lock().unwrap().is_empty());
    }

    #[test]
    fn a_share_of_the_screen_lands_inside_it() {
        assert_eq!(point(Spot { x: 0.5, y: 1.0 }, (40, 80)), (20, 79));
        assert_eq!(point(Spot { x: -0.2, y: 1.4 }, (402, 874)), (0, 873));
    }
}
