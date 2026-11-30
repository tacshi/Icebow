use std::{future::Future, time::Duration};

use anyhow::{Context, Result, anyhow, bail};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

use super::picture::Rgb;

const PORT: u16 = 5037;
const EMULATOR: &str = "emulator-";
const QUICK: Duration = Duration::from_secs(3);
const CAPTURE: Duration = Duration::from_secs(10);
const NOT_RUNNING: &str = "Android\u{2019}s emulators are reached through adb, and adb isn\u{2019}t running.";
const AVD_NAMES: &str = "getprop ro.boot.qemu.avd_name; getprop ro.kernel.qemu.avd_name";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Emulator {
    pub serial: String,
    pub model: Option<String>,
}

pub(super) struct Adb {
    port: u16,
}

impl Adb {
    pub(super) fn of_this_machine() -> Self {
        let port = std::env::var("ANDROID_ADB_SERVER_PORT").ok().and_then(|port| port.parse().ok());
        Self::at(port.unwrap_or(PORT))
    }

    pub(super) fn at(port: u16) -> Self {
        Self { port }
    }

    async fn open(&self) -> Result<TcpStream> {
        TcpStream::connect(("127.0.0.1", self.port)).await.map_err(|_| anyhow!(NOT_RUNNING))
    }

    pub(super) async fn emulators(&self) -> Result<Vec<Emulator>> {
        let listed = within(QUICK, async {
            let mut adb = self.open().await?;
            ask(&mut adb, "host:devices-l").await?;
            sized(&mut adb).await
        })
        .await?;
        Ok(emulators(&listed))
    }

    pub(super) async fn name(&self, emulator: &Emulator) -> String {
        let named = self.shell(&emulator.serial, AVD_NAMES).await.unwrap_or_default();
        let named = named.lines().map(str::trim).find(|line| !line.is_empty());
        let named = named.or(emulator.model.as_deref()).map(|name| name.replace('_', " "));
        named.unwrap_or_else(|| "Android emulator".to_owned())
    }

    pub(super) async fn capture(&self, serial: &str) -> Result<Rgb> {
        let raw = within(CAPTURE, self.on(serial, "exec:screencap")).await?;
        tokio::task::spawn_blocking(move || screencap(&raw)).await?
    }

    pub(super) async fn shell(&self, serial: &str, command: &str) -> Result<String> {
        let said = within(QUICK, self.on(serial, &format!("shell:{command}"))).await?;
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
        _ => bail!("adb answered in a way Tern does not know"),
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
            let model = words.find_map(|word| word.strip_prefix("model:")).map(str::to_owned);
            Some(Emulator { serial: serial.to_owned(), model })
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
        _ => bail!("The emulator\u{2019}s screen is in a form Tern does not read."),
    };
    let size = width as usize * height as usize * each;
    let header = [16, 12].into_iter().find(|header| raw.len() >= header + size);
    let Some(header) = header.filter(|_| size > 0) else {
        bail!("The emulator\u{2019}s picture of its screen was cut short.")
    };
    let pixels = &raw[header..header + size];
    let mut data = Vec::with_capacity(width as usize * height as usize * 3);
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
        assert_eq!(emulators(listed), vec![Emulator { serial: "emulator-5554".into(), model }]);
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
        let emulator = Emulator { serial: "emulator-5554".into(), model: Some("sdk_gphone64".into()) };
        assert_eq!(Adb::at(adb.port).name(&emulator).await, "Pixel 8 API 35");
        let unnamed = fake_adb("", "", Vec::new()).await;
        assert_eq!(Adb::at(unnamed.port).name(&emulator).await, "sdk gphone64");
    }

    #[tokio::test]
    async fn without_adb_running_there_is_nothing_to_list_and_it_says_so() {
        let free = TcpListener::bind(("127.0.0.1", 0)).await.unwrap().local_addr().unwrap().port();
        let why = Adb::at(free).emulators().await.unwrap_err().to_string();
        assert!(why.contains("adb isn\u{2019}t running"), "{why}");
    }
}
