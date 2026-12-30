use std::{
    collections::HashMap,
    future::Future,
    sync::{Mutex, MutexGuard},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use icebow_proto::{Simulator, SimulatorButton, SimulatorId, System, Touch};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

use super::{held, hold_duration, picture::Rgb, point};

pub(super) const PREFIX: &str = "android:";
const SWIPE_MS: u32 = 300;
const DRAG_MS: u32 = 600;
const HOME: u32 = 3;
const BACK: u32 = 4;
const POWER: u32 = 26;
const APP_SWITCH: u32 = 187;
/// On its side, or upright again. Turning by the sensors goes off, or they would turn it back.
const ROTATE: &str = "r=$(settings get system user_rotation); settings put system accelerometer_rotation 0; \
                      settings put system user_rotation $((1 - r % 2))";
const APPEARANCE: &str = "case \"$(cmd uimode night)\" in *yes*) cmd uimode night no;; *) cmd uimode night yes;; esac";
const PORT: u16 = 5037;
const EMULATOR: &str = "emulator-";
const QUICK: Duration = Duration::from_secs(3);
const CAPTURE: Duration = Duration::from_secs(10);
const NOT_RUNNING: &str = "Android\u{2019}s emulators are reached through adb, and adb isn\u{2019}t running.";
const AVD_NAMES: &str = "getprop ro.boot.qemu.avd_name; getprop ro.kernel.qemu.avd_name";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Emulator {
    serial: String,
    model: Option<String>,
    transport_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CachedName {
    transport_id: Option<String>,
    name: String,
}

pub(super) struct Android {
    adb: Adb,
    names: Mutex<HashMap<String, CachedName>>,
    screens: Mutex<HashMap<String, (u32, u32)>>,
}

impl Android {
    pub(super) fn of_this_machine() -> Self {
        let port = crate::current_host_overrides()
            .and_then(|o| o.adb_server_port)
            .or_else(|| std::env::var("ANDROID_ADB_SERVER_PORT").ok().and_then(|port| port.parse().ok()));
        Self::at(port.unwrap_or(PORT))
    }

    pub(super) fn at(port: u16) -> Self {
        Self { adb: Adb { port }, names: Mutex::new(HashMap::new()), screens: Mutex::new(HashMap::new()) }
    }

    fn names(&self) -> MutexGuard<'_, HashMap<String, CachedName>> {
        held(&self.names)
    }

    fn screens(&self) -> MutexGuard<'_, HashMap<String, (u32, u32)>> {
        held(&self.screens)
    }

    pub(super) async fn running(&self) -> Vec<Simulator> {
        let emulators = self.adb.emulators().await.unwrap_or_default();
        self.names().retain(|serial, _| emulators.iter().any(|emulator| emulator.serial == *serial));
        let mut running = Vec::with_capacity(emulators.len());
        for emulator in emulators {
            let known = self
                .names()
                .get(&emulator.serial)
                .filter(|cached| cached.transport_id == emulator.transport_id)
                .map(|cached| cached.name.clone());
            let name = match known {
                Some(name) => name,
                None => {
                    let name = self.adb.name(&emulator).await;
                    self.names().insert(
                        emulator.serial.clone(),
                        CachedName { transport_id: emulator.transport_id.clone(), name: name.clone() },
                    );
                    name
                }
            };
            let id = SimulatorId(format!("{PREFIX}{}", emulator.serial));
            running.push(Simulator { id, name, system: System::Android });
        }
        running
    }

    pub(super) fn cached_name_of(&self, serial: &str) -> Option<String> {
        self.names().iter().find(|(known, _)| known.eq_ignore_ascii_case(serial)).map(|(_, cached)| cached.name.clone())
    }

    pub(super) async fn name_of(&self, serial: &str) -> Option<String> {
        let emulators = self.adb.emulators().await.ok()?;
        let emulator = emulators.into_iter().find(|emulator| emulator.serial.eq_ignore_ascii_case(serial))?;
        let cached = self
            .names()
            .get(&emulator.serial)
            .filter(|cached| cached.transport_id == emulator.transport_id)
            .map(|cached| cached.name.clone());
        if cached.is_some() {
            return cached;
        }
        let name = self.adb.name(&emulator).await;
        self.names().insert(emulator.serial, CachedName { transport_id: emulator.transport_id, name: name.clone() });
        Some(name)
    }

    pub(super) async fn look(&self, serial: &str) -> Result<Rgb> {
        let whole = self.adb.capture(serial).await?;
        self.screens().insert(serial.to_owned(), (whole.width, whole.height));
        Ok(whole)
    }

    pub(super) async fn touch(&self, serial: &str, touch: Touch) -> Result<()> {
        let (command, extra) = match touch {
            Touch::Button { button } => (pressing(button), Duration::ZERO),
            Touch::Tap { at } => {
                let (x, y) = point(at, self.screen(serial).await?);
                (format!("input tap {x} {y}"), Duration::ZERO)
            }
            Touch::Hold { at, duration_ms } => {
                let (x, y) = point(at, self.screen(serial).await?);
                let duration = hold_duration(duration_ms);
                let ms = duration.as_millis();
                (format!("input swipe {x} {y} {x} {y} {ms}"), duration)
            }
            Touch::Swipe { from, to } => {
                let screen = self.screen(serial).await?;
                let ((x, y), (to_x, to_y)) = (point(from, screen), point(to, screen));
                (format!("input swipe {x} {y} {to_x} {to_y} {SWIPE_MS}"), Duration::ZERO)
            }
            Touch::Drag { from, to, hold_ms } => {
                let screen = self.screen(serial).await?;
                let ((x, y), (to_x, to_y)) = (point(from, screen), point(to, screen));
                let hold = hold_duration(hold_ms);
                let extra = hold + Duration::from_millis(u64::from(DRAG_MS));
                let command = format!("input draganddrop {x} {y} {to_x} {to_y} {DRAG_MS}");
                let said = self.adb.shell_within(serial, &command, QUICK + extra).await?;
                if said.contains("Unknown command") {
                    let total_ms = u64::from(DRAG_MS) + hold.as_millis() as u64;
                    let fallback = format!("input swipe {x} {y} {to_x} {to_y} {total_ms}");
                    self.adb.shell_within(serial, &fallback, QUICK + extra).await?;
                }
                return Ok(());
            }
        };
        self.adb.shell_within(serial, &command, QUICK + extra).await?;
        if touch == (Touch::Button { button: SimulatorButton::Rotate }) {
            self.screens().remove(serial);
        }
        Ok(())
    }

    pub(super) async fn screenshot(&self, serial: &str) -> Result<Vec<u8>> {
        within(CAPTURE, self.adb.on(serial, "exec:screencap -p")).await
    }

    async fn screen(&self, serial: &str) -> Result<(u32, u32)> {
        let known = self.screens().get(serial).copied();
        match known {
            Some(known) => Ok(known),
            None => self.look(serial).await.map(|whole| (whole.width, whole.height)),
        }
    }
}

/// What the emulator's shell is told for `button` to be pressed.
fn pressing(button: SimulatorButton) -> String {
    let key = match button {
        SimulatorButton::Home => HOME,
        SimulatorButton::Back => BACK,
        SimulatorButton::AppSwitcher => APP_SWITCH,
        SimulatorButton::Lock => POWER,
        SimulatorButton::Rotate => return ROTATE.to_owned(),
        SimulatorButton::Appearance => return APPEARANCE.to_owned(),
    };
    format!("input keyevent {key}")
}

struct Adb {
    port: u16,
}

impl Adb {
    async fn open(&self) -> Result<TcpStream> {
        TcpStream::connect(("127.0.0.1", self.port)).await.map_err(|_| anyhow!(NOT_RUNNING))
    }

    async fn emulators(&self) -> Result<Vec<Emulator>> {
        let listed = within(QUICK, async {
            let mut adb = self.open().await?;
            ask(&mut adb, "host:devices-l").await?;
            sized(&mut adb).await
        })
        .await?;
        Ok(emulators(&listed))
    }

    async fn name(&self, emulator: &Emulator) -> String {
        let named = self.shell(&emulator.serial, AVD_NAMES).await.unwrap_or_default();
        let named = named.lines().map(str::trim).find(|line| !line.is_empty());
        let named = named.or(emulator.model.as_deref()).map(|name| name.replace('_', " "));
        named.unwrap_or_else(|| "Android emulator".to_owned())
    }

    async fn capture(&self, serial: &str) -> Result<Rgb> {
        let raw = within(CAPTURE, self.on(serial, "exec:screencap")).await?;
        tokio::task::spawn_blocking(move || screencap(&raw)).await?
    }

    async fn shell(&self, serial: &str, command: &str) -> Result<String> {
        self.shell_within(serial, command, QUICK).await
    }

    async fn shell_within(&self, serial: &str, command: &str, limit: Duration) -> Result<String> {
        let said = within(limit, self.on(serial, &format!("shell:{command}"))).await?;
        Ok(String::from_utf8_lossy(&said).into_owned())
    }

    async fn on(&self, serial: &str, service: &str) -> Result<Vec<u8>> {
        let mut adb = self.open().await?;
        ask(&mut adb, &format!("host:transport:{serial}")).await?;
        ask(&mut adb, service).await?;
        let mut out = Vec::new();
        adb.read_to_end(&mut out).await?;
        Ok(out)
    }
}

async fn within<T>(limit: Duration, work: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::time::timeout(limit, work).await.map_err(|_| anyhow!("The Android emulator took too long to answer."))?
}

async fn ask(adb: &mut TcpStream, service: &str) -> Result<()> {
    adb.write_all(format!("{:04x}{service}", service.len()).as_bytes()).await?;
    let mut status = [0_u8; 4];
    adb.read_exact(&mut status).await.context("adb closed the connection")?;
    match &status {
        b"OKAY" => Ok(()),
        b"FAIL" => bail!("adb refused: {}", sized(adb).await.unwrap_or_default()),
        _ => bail!("adb answered in a way Icebow does not know"),
    }
}

async fn sized(adb: &mut TcpStream) -> Result<String> {
    let mut length = [0_u8; 4];
    adb.read_exact(&mut length).await?;
    let length = usize::from_str_radix(std::str::from_utf8(&length)?, 16)?;
    let mut text = vec![0_u8; length];
    adb.read_exact(&mut text).await?;
    Ok(String::from_utf8_lossy(&text).into_owned())
}

fn emulators(listed: &str) -> Vec<Emulator> {
    listed
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let serial = words.next().filter(|serial| serial.starts_with(EMULATOR))?;
            if words.next() != Some("device") {
                return None;
            }
            let mut model = None;
            let mut transport_id = None;
            for word in words {
                if let Some(value) = word.strip_prefix("model:") {
                    model = Some(value.to_owned());
                } else if let Some(value) = word.strip_prefix("transport_id:") {
                    transport_id = Some(value.to_owned());
                }
            }
            Some(Emulator { serial: serial.to_owned(), model, transport_id })
        })
        .collect()
}

fn screencap(raw: &[u8]) -> Result<Rgb> {
    let word = |at: usize| raw.get(at..at + 4).map(|four| u32::from_le_bytes([four[0], four[1], four[2], four[3]]));
    let (Some(width), Some(height), Some(format)) = (word(0), word(4), word(8)) else {
        bail!("The emulator gave no picture of its screen.")
    };
    let each = match format {
        1 | 2 | 5 => 4,
        3 => 3,
        4 => 2,
        _ => bail!("The emulator\u{2019}s screen is in a form Icebow does not read."),
    };
    let size = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(each))
        .context("The emulator\u{2019}s picture of its screen is too large.")?;
    let header = [16_usize, 12].into_iter().find(|header| header.checked_add(size) == Some(raw.len())).or_else(|| {
        [16_usize, 12].into_iter().find(|header| header.checked_add(size).is_some_and(|end| raw.len() >= end))
    });
    let Some(header) = header.filter(|_| size > 0) else {
        bail!("The emulator\u{2019}s picture of its screen was cut short.")
    };
    let pixels = &raw[header..header + size];
    let out_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(3))
        .context("The emulator\u{2019}s picture of its screen is too large.")?;
    let mut data = Vec::with_capacity(out_len);
    for pixel in pixels.chunks_exact(each) {
        data.extend_from_slice(&match format {
            5 => [pixel[2], pixel[1], pixel[0]],
            4 => {
                let packed = u16::from_le_bytes([pixel[0], pixel[1]]);
                let wide = |bits: u16, most: u16| (u32::from(bits) * 255 / u32::from(most)) as u8;
                [wide(packed >> 11, 31), wide((packed >> 5) & 63, 63), wide(packed & 31, 31)]
            }
            _ => [pixel[0], pixel[1], pixel[2]],
        });
    }
    Ok(Rgb { width, height, data })
}

#[cfg(test)]
pub(super) mod tests {
    use std::sync::{Arc, Mutex};

    use tokio::net::TcpListener;

    use icebow_proto::Spot;

    use super::*;

    pub(crate) struct FakeAdb {
        pub port: u16,
        pub asked: Arc<Mutex<Vec<String>>>,
    }

    pub(crate) fn screen(width: u32, height: u32) -> Vec<u8> {
        let mut raw = Vec::new();
        for word in [width, height, 1, 0] {
            raw.extend_from_slice(&word.to_le_bytes());
        }
        for at in 0..width * height {
            raw.extend_from_slice(&[(at % 256) as u8, 40, 200, 255]);
        }
        raw
    }

    async fn heard(stream: &mut TcpStream) -> Option<String> {
        let mut length = [0_u8; 4];
        stream.read_exact(&mut length).await.ok()?;
        let length = usize::from_str_radix(std::str::from_utf8(&length).ok()?, 16).ok()?;
        let mut asked = vec![0_u8; length];
        stream.read_exact(&mut asked).await.ok()?;
        String::from_utf8(asked).ok()
    }

    pub(crate) async fn fake_adb(devices: &'static str, avd: &'static str, picture: Vec<u8>) -> FakeAdb {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let kept = asked.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let (asked, picture) = (kept.clone(), picture.clone());
                tokio::spawn(async move {
                    while let Some(service) = heard(&mut stream).await {
                        asked.lock().unwrap().push(service.clone());
                        stream.write_all(b"OKAY").await.unwrap();
                        let answer = if service == "host:devices-l" {
                            format!("{:04x}{devices}", devices.len()).into_bytes()
                        } else if service == "exec:screencap" {
                            picture.clone()
                        } else if service == format!("shell:{AVD_NAMES}") {
                            avd.as_bytes().to_vec()
                        } else if service.starts_with("shell:") {
                            Vec::new()
                        } else {
                            continue;
                        };
                        stream.write_all(&answer).await.unwrap();
                        return;
                    }
                });
            }
        });
        FakeAdb { port, asked }
    }

    #[test]
    fn only_emulators_ready_to_use_are_listed_with_the_model_they_say() {
        let listed = "emulator-5554          device product:sdk_gphone64_arm64 model:sdk_gphone64_arm64 device:emu64a transport_id:1\n\
                      emulator-5556          offline transport_id:2\n\
                      R58M123ABC             device usb:1-1 product:beyond model:SM_G973F transport_id:3\n";
        let model = Some("sdk_gphone64_arm64".to_owned());
        assert_eq!(
            emulators(listed),
            vec![Emulator { serial: "emulator-5554".into(), model, transport_id: Some("1".into()) }]
        );
    }

    #[test]
    fn a_screencap_is_read_with_either_header_and_in_each_pixel_form() {
        let picture = screencap(&screen(2, 1)).unwrap();
        assert_eq!((picture.width, picture.height, picture.data), (2, 1, vec![0, 40, 200, 1, 40, 200]));
        let mut older = Vec::new();
        for word in [1_u32, 1, 4] {
            older.extend_from_slice(&word.to_le_bytes());
        }
        older.extend_from_slice(&0xf800_u16.to_le_bytes());
        assert_eq!(screencap(&older).unwrap().data, vec![255, 0, 0]);
        assert!(screencap(&screen(2, 2)[..20]).is_err());
    }

    #[tokio::test]
    async fn an_emulator_is_named_by_its_virtual_device_and_else_by_its_model() {
        let adb = fake_adb("", "\nPixel_8_API_35\n", Vec::new()).await;
        let emulator =
            Emulator { serial: "emulator-5554".into(), model: Some("sdk_gphone64".into()), transport_id: None };
        assert_eq!(Adb { port: adb.port }.name(&emulator).await, "Pixel 8 API 35");
        let unnamed = fake_adb("", "", Vec::new()).await;
        assert_eq!(Adb { port: unnamed.port }.name(&emulator).await, "sdk gphone64");
    }

    #[tokio::test]
    async fn without_adb_running_there_is_nothing_to_list_and_it_says_so() {
        let free = TcpListener::bind(("127.0.0.1", 0)).await.unwrap().local_addr().unwrap().port();
        let why = Adb { port: free }.emulators().await.unwrap_err().to_string();
        assert!(why.contains("adb isn\u{2019}t running"), "{why}");
    }

    const LISTED: &str = "emulator-5554 device product:sdk model:sdk_gphone64 transport_id:1\n";

    #[tokio::test]
    async fn a_running_emulator_is_listed_once_named_and_its_name_is_not_asked_again() {
        let adb = fake_adb(LISTED, "Pixel_8_API_35\n", Vec::new()).await;
        let android = Android::at(adb.port);
        let pixel = Simulator {
            id: SimulatorId("android:emulator-5554".into()),
            name: "Pixel 8 API 35".into(),
            system: System::Android,
        };
        assert_eq!(android.running().await, vec![pixel.clone()]);
        assert_eq!(android.running().await, vec![pixel]);
        let named = adb.asked.lock().unwrap().iter().filter(|asked| asked.contains("avd_name")).count();
        assert_eq!(named, 1);
    }

    #[tokio::test]
    async fn name_of_resolves_an_emulator_serial_and_caches_the_friendly_name() {
        let adb = fake_adb(LISTED, "Pixel_8_API_35\n", Vec::new()).await;
        let android = Android::at(adb.port);
        assert_eq!(android.name_of("emulator-5554").await.as_deref(), Some("Pixel 8 API 35"));
        assert_eq!(android.name_of("EMULATOR-5554").await.as_deref(), Some("Pixel 8 API 35"));
        assert_eq!(android.name_of("emulator-5556").await, None);
        let named = adb.asked.lock().unwrap().iter().filter(|asked| asked.contains("avd_name")).count();
        assert_eq!(named, 1);
    }

    #[tokio::test]
    async fn restarting_an_emulator_on_the_same_port_refreshes_its_cached_name() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new((LISTED.to_owned(), "Pixel_8_API_35\n".to_owned())));
        let shared = state.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let shared = shared.clone();
                tokio::spawn(async move {
                    while let Some(service) = heard(&mut stream).await {
                        stream.write_all(b"OKAY").await.unwrap();
                        let (devices, avd) = shared.lock().unwrap().clone();
                        let answer = if service == "host:devices-l" {
                            format!("{:04x}{devices}", devices.len()).into_bytes()
                        } else if service == format!("shell:{AVD_NAMES}") {
                            avd.into_bytes()
                        } else {
                            continue;
                        };
                        stream.write_all(&answer).await.unwrap();
                        return;
                    }
                });
            }
        });

        let android = Android::at(port);
        assert_eq!(android.running().await[0].name, "Pixel 8 API 35");
        assert_eq!(android.cached_name_of("emulator-5554").as_deref(), Some("Pixel 8 API 35"));

        *state.lock().unwrap() = (
            "emulator-5554 device product:sdk model:sdk_gphone64 transport_id:2\n".to_owned(),
            "Pixel_9_API_36\n".to_owned(),
        );
        assert_eq!(android.running().await[0].name, "Pixel 9 API 36");
        assert_eq!(android.name_of("emulator-5554").await.as_deref(), Some("Pixel 9 API 36"));
    }

    #[tokio::test]
    async fn a_touch_lands_on_the_pixel_of_the_screen_last_seen() {
        let adb = fake_adb(LISTED, "", screen(40, 80)).await;
        let android = Android::at(adb.port);
        let whole = android.look("emulator-5554").await.unwrap();
        assert_eq!((whole.width, whole.height), (40, 80));
        android.touch("emulator-5554", Touch::Tap { at: Spot { x: 0.5, y: 1.0 } }).await.unwrap();
        android.touch("emulator-5554", Touch::Hold { at: Spot { x: 0.25, y: 0.5 }, duration_ms: 900 }).await.unwrap();
        let swipe = Touch::Swipe { from: Spot { x: 0.0, y: 0.75 }, to: Spot { x: 0.0, y: 0.25 } };
        android.touch("emulator-5554", swipe).await.unwrap();
        let drag = Touch::Drag { from: Spot { x: 0.25, y: 0.5 }, to: Spot { x: 0.75, y: 0.25 }, hold_ms: 600 };
        android.touch("emulator-5554", drag).await.unwrap();
        android.touch("emulator-5554", Touch::Button { button: SimulatorButton::Back }).await.unwrap();
        let asked = adb.asked.lock().unwrap().clone();
        let shell: Vec<&str> = asked.iter().filter_map(|asked| asked.strip_prefix("shell:")).collect();
        assert_eq!(
            shell,
            [
                "input tap 20 79",
                "input swipe 10 40 10 40 900",
                "input swipe 0 59 0 20 300",
                "input draganddrop 10 40 29 20 600",
                "input keyevent 4"
            ]
        );
        assert!(asked.iter().all(|asked| !asked.starts_with("host:transport:") || asked.ends_with("emulator-5554")));
        assert_eq!(asked.iter().filter(|asked| *asked == "exec:screencap").count(), 1);
    }

    #[tokio::test]
    async fn a_touch_after_a_turn_lands_on_the_screen_as_it_is_then() {
        let adb = fake_adb(LISTED, "", screen(40, 80)).await;
        let android = Android::at(adb.port);
        let press = |button| android.touch("emulator-5554", Touch::Button { button });
        android.look("emulator-5554").await.unwrap();
        press(SimulatorButton::AppSwitcher).await.unwrap();
        press(SimulatorButton::Lock).await.unwrap();
        press(SimulatorButton::Rotate).await.unwrap();
        android.touch("emulator-5554", Touch::Tap { at: Spot { x: 0.5, y: 1.0 } }).await.unwrap();
        let asked = adb.asked.lock().unwrap().clone();
        let said: Vec<&str> = asked.iter().map(String::as_str).filter(|asked| !asked.starts_with("host:")).collect();
        let turn = format!("shell:{ROTATE}");
        let expected = [
            "exec:screencap",
            "shell:input keyevent 187",
            "shell:input keyevent 26",
            &turn,
            "exec:screencap",
            "shell:input tap 20 79",
        ];
        assert_eq!(said, expected, "the screen is measured again once it turned");
    }
}
