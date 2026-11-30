mod android;
mod picture;

use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard},
};

use anyhow::{Result, bail};
use tern_proto::{Bytes, Simulator, SimulatorButton, SimulatorId, SimulatorPicture, Spot, System, Touch};

use self::android::Adb;

const ANDROID: &str = "android:";
const SWIPE_MS: u32 = 300;
const HOME: u32 = 3;
const BACK: u32 = 4;

pub(crate) struct Simulators {
    adb: Adb,
    names: Mutex<HashMap<String, String>>,
    screens: Mutex<HashMap<String, (u32, u32)>>,
}

fn serial(simulator: &SimulatorId) -> Result<&str> {
    match simulator.0.strip_prefix(ANDROID) {
        Some(serial) => Ok(serial),
        None => bail!("Tern shows Android\u{2019}s emulators, and not yet that simulator."),
    }
}

fn pixel(at: Spot, (width, height): (u32, u32)) -> (u32, u32) {
    let along = |share: f64, whole: u32| (share.clamp(0.0, 1.0) * f64::from(whole.saturating_sub(1))).round() as u32;
    (along(at.x, width), along(at.y, height))
}

impl Simulators {
    pub(crate) fn of_this_machine() -> Self {
        Self::with(Adb::of_this_machine())
    }

    fn with(adb: Adb) -> Self {
        Self { adb, names: Mutex::new(HashMap::new()), screens: Mutex::new(HashMap::new()) }
    }

    fn names(&self) -> MutexGuard<'_, HashMap<String, String>> {
        self.names.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn screens(&self) -> MutexGuard<'_, HashMap<String, (u32, u32)>> {
        self.screens.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) async fn running(&self) -> Vec<Simulator> {
        let emulators = self.adb.emulators().await.unwrap_or_default();
        let mut running = Vec::with_capacity(emulators.len());
        for emulator in emulators {
            let known = self.names().get(&emulator.serial).cloned();
            let name = match known {
                Some(name) => name,
                None => {
                    let name = self.adb.name(&emulator).await;
                    self.names().insert(emulator.serial.clone(), name.clone());
                    name
                }
            };
            let id = SimulatorId(format!("{ANDROID}{}", emulator.serial));
            running.push(Simulator { id, name, system: System::Android });
        }
        running
    }

    pub(crate) async fn look(&self, simulator: &SimulatorId, width: u32) -> Result<SimulatorPicture> {
        let serial = serial(simulator)?;
        let whole = self.adb.capture(serial).await?;
        self.screens().insert(serial.to_owned(), (whole.width, whole.height));
        let shown = tokio::task::spawn_blocking(move || {
            let shown = whole.scaled(width);
            shown.jpeg().map(|jpeg| (jpeg, shown.width, shown.height))
        });
        let (jpeg, width, height) = shown.await??;
        Ok(SimulatorPicture { simulator: simulator.clone(), jpeg: Bytes(jpeg), width, height })
    }

    pub(crate) async fn touch(&self, simulator: &SimulatorId, touch: Touch) -> Result<()> {
        let serial = serial(simulator)?;
        let command = match touch {
            Touch::Button { button: SimulatorButton::Home } => format!("input keyevent {HOME}"),
            Touch::Button { button: SimulatorButton::Back } => format!("input keyevent {BACK}"),
            Touch::Tap { at } => {
                let (x, y) = pixel(at, self.screen(serial).await?);
                format!("input tap {x} {y}")
            }
            Touch::Swipe { from, to } => {
                let screen = self.screen(serial).await?;
                let ((x, y), (to_x, to_y)) = (pixel(from, screen), pixel(to, screen));
                format!("input swipe {x} {y} {to_x} {to_y} {SWIPE_MS}")
            }
        };
        self.adb.shell(serial, &command).await.map(drop)
    }

    async fn screen(&self, serial: &str) -> Result<(u32, u32)> {
        if let Some(known) = self.screens().get(serial).copied() {
            return Ok(known);
        }
        let whole = self.adb.capture(serial).await?;
        let screen = (whole.width, whole.height);
        self.screens().insert(serial.to_owned(), screen);
        Ok(screen)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        android::tests::{fake_adb, screen},
        *,
    };

    const LISTED: &str = "emulator-5554 device product:sdk model:sdk_gphone64 transport_id:1\n";

    #[tokio::test]
    async fn a_running_emulator_is_listed_once_named_and_its_name_is_not_asked_again() {
        let adb = fake_adb(LISTED, "Pixel_8_API_35\n", Vec::new()).await;
        let simulators = Simulators::with(Adb::at(adb.port));
        let pixel = Simulator {
            id: SimulatorId("android:emulator-5554".into()),
            name: "Pixel 8 API 35".into(),
            system: System::Android,
        };
        assert_eq!(simulators.running().await, vec![pixel.clone()]);
        assert_eq!(simulators.running().await, vec![pixel]);
        let named = adb.asked.lock().unwrap().iter().filter(|asked| asked.contains("avd_name")).count();
        assert_eq!(named, 1);
    }

    #[tokio::test]
    async fn a_look_is_a_jpeg_no_wider_than_asked_and_a_tap_lands_on_the_pixel_it_was_shown_at() {
        let adb = fake_adb(LISTED, "", screen(40, 80)).await;
        let simulators = Simulators::with(Adb::at(adb.port));
        let pixel = SimulatorId("android:emulator-5554".into());
        let picture = simulators.look(&pixel, 20).await.unwrap();
        assert_eq!((picture.width, picture.height), (20, 40));
        assert_eq!(&picture.jpeg.0[..2], &[0xff, 0xd8]);
        simulators.touch(&pixel, Touch::Tap { at: Spot { x: 0.5, y: 1.0 } }).await.unwrap();
        let swipe = Touch::Swipe { from: Spot { x: 0.0, y: 0.75 }, to: Spot { x: 0.0, y: 0.25 } };
        simulators.touch(&pixel, swipe).await.unwrap();
        simulators.touch(&pixel, Touch::Button { button: SimulatorButton::Back }).await.unwrap();
        let asked = adb.asked.lock().unwrap().clone();
        let shell: Vec<&str> = asked.iter().filter_map(|asked| asked.strip_prefix("shell:")).collect();
        assert_eq!(shell, ["input tap 20 79", "input swipe 0 59 0 20 300", "input keyevent 4"]);
        assert!(asked.iter().all(|asked| !asked.starts_with("host:transport:") || asked.ends_with("emulator-5554")));
    }

    #[tokio::test]
    async fn a_simulator_of_another_system_is_not_reached_through_adb() {
        let adb = fake_adb(LISTED, "", Vec::new()).await;
        let simulators = Simulators::with(Adb::at(adb.port));
        let iphone = SimulatorId("ios:5A3C9F0E".into());
        assert!(simulators.look(&iphone, 400).await.unwrap_err().to_string().contains("not yet"));
        assert!(adb.asked.lock().unwrap().is_empty());
    }
}
