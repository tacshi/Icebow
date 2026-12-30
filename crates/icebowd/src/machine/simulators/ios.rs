use std::{
    collections::{BTreeSet, HashMap},
    ffi::{OsStr, OsString, c_int, c_void},
    path::PathBuf,
    process::Stdio,
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use icebow_proto::{Simulator, SimulatorButton, SimulatorId, System, Touch};
use serde_json::Value;
use tokio::process::Command;

use super::{held, hold_duration, picture::Rgb, point};

pub(super) const PREFIX: &str = "ios:";
const RUNTIME_PREFIX: &str = "com.apple.CoreSimulator.SimRuntime.";
const IOS: &str = "com.apple.CoreSimulator.SimRuntime.iOS-";
const DEVICES: &str = "/CoreSimulator/Devices/";
const LAUNCHD: &[u8] = b"launchd_sim";
const QUICK: Duration = Duration::from_secs(5);
const CAPTURE: Duration = Duration::from_secs(10);
const SWIPE_SECONDS: &str = "0.3";
const DRAG_SECONDS: &str = "0.6";
const DRAG_DURATION: Duration = Duration::from_millis(600);
const SELECTED: &str = "--input-mode selected";
const AMBIGUOUS: &str = "Cannot choose between";
const NEEDS_AXE: &str = "That needs AXe on the host. Install it there with brew install cameroncooke/axe/axe.";
const NO_BACK: &str = "An iOS simulator has no Back button.";
/// Two presses of Home, close enough together to show the open apps.
const HOME_TWICE: [&str; 7] = ["batch", "--input-mode", "selected", "--step", "button home", "--step", "button home"];
/// How long an app has to turn with the device. One that will not is not waited for longer.
const TURN_SECONDS: &str = "4";
const DID_NOT_TURN: &str = "did not turn";
const APP_STAYS: &str = "The simulator turned, but the app on its screen doesn\u{2019}t rotate.";
const SLOW: &str = "The iOS simulator took too long to answer.";
const CTL_KERN: c_int = 1;
const KERN_ARGMAX: c_int = 8;
const KERN_PROCARGS2: c_int = 49;

unsafe extern "C" {
    fn proc_listallpids(buffer: *mut c_void, size: c_int) -> c_int;
    fn proc_name(pid: c_int, buffer: *mut c_void, size: u32) -> c_int;
    fn sysctl(
        name: *const c_int,
        length: u32,
        old: *mut c_void,
        old_length: *mut usize,
        new: *const c_void,
        new_length: usize,
    ) -> c_int;
}

#[derive(Default)]
struct Listed {
    booted: BTreeSet<String>,
    simulators: Vec<Simulator>,
}

#[derive(Default, Clone, Copy)]
struct Screen {
    primary: bool,
    pixels: Option<(u32, u32)>,
    scale: Option<f64>,
    /// How often it was turned: a picture from before a turn says nothing of how large the screen is after.
    turns: u32,
}

impl Screen {
    /// The way to turn it: on its side, or upright again. AXe goes by what the screen shows, whichever way
    /// the device is held, and going on round would hang an iPhone upside down, which it does not show.
    fn turn(self) -> Gesture {
        Gesture::Rotate { back: self.pixels.is_some_and(|(width, height)| width > height) }
    }
}

#[derive(Default)]
struct KnownNames {
    all_loaded: bool,
    devices: HashMap<String, KnownDevice>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct KnownDevice {
    name: String,
    runtime: Option<String>,
}

impl KnownNames {
    fn display_name(&self, udid: &str) -> Option<String> {
        let key = udid.to_ascii_uppercase();
        let device = self.devices.get(&key)?;
        let duplicates = self.devices.values().filter(|other| other.name.eq_ignore_ascii_case(&device.name)).count();
        Some(disambiguated_name(&device.name, device.runtime.as_deref(), duplicates > 1))
    }
}

#[derive(Default)]
pub(super) struct Ios {
    listed: Mutex<Listed>,
    known_names: Mutex<KnownNames>,
    screens: Mutex<HashMap<String, Screen>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SimDevice {
    udid: String,
    name: String,
    runtime: Option<String>,
    ios: bool,
    booted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gesture {
    Tap((u32, u32)),
    Hold((u32, u32), Duration),
    Swipe((u32, u32), (u32, u32)),
    Drag((u32, u32), (u32, u32), Duration),
    Home,
    AppSwitcher,
    Lock,
    /// A quarter to the left, or `back` to the right.
    Rotate {
        back: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Toucher {
    Axe(PathBuf),
    Idb(PathBuf),
}

impl Ios {
    pub(super) fn of_this_machine() -> Self {
        Self::default()
    }

    fn listed(&self) -> MutexGuard<'_, Listed> {
        held(&self.listed)
    }

    fn screen(&self, udid: &str) -> Screen {
        held(&self.screens).get(udid).copied().unwrap_or_default()
    }

    fn keep(&self, udid: &str, change: impl FnOnce(&mut Screen)) {
        change(held(&self.screens).entry(udid.to_owned()).or_default());
    }

    pub(super) async fn running(&self) -> Vec<Simulator> {
        let running = tokio::task::spawn_blocking(simulators_running).await.unwrap_or_default();
        {
            let mut listed = self.listed();
            if running.is_empty() {
                *listed = Listed::default();
            }
            if listed.booted == running {
                return listed.simulators.clone();
            }
        }
        let asked = simctl(&["list", "devices", "booted", "-j"], QUICK).await;
        let Ok(booted) = asked.and_then(|listed| booted(&listed)) else { return Vec::new() };
        {
            let mut known = held(&self.known_names);
            for device in &booted {
                known.devices.insert(
                    device.udid.to_ascii_uppercase(),
                    KnownDevice { name: device.name.clone(), runtime: device.runtime.clone() },
                );
            }
        }
        let ios_booted: Vec<&SimDevice> = booted.iter().filter(|device| device.ios).collect();
        let simulators: Vec<Simulator> = ios_booted
            .iter()
            .map(|device| {
                let duplicates =
                    ios_booted.iter().filter(|other| other.name.eq_ignore_ascii_case(&device.name)).count();
                Simulator {
                    id: SimulatorId(format!("{PREFIX}{}", device.udid)),
                    name: disambiguated_name(&device.name, device.runtime.as_deref(), duplicates > 1),
                    system: System::Ios,
                }
            })
            .collect();
        let booted = booted.into_iter().map(|device| device.udid).collect();
        *self.listed() = Listed { booted, simulators: simulators.clone() };
        simulators
    }

    pub(super) fn cached_name_of(&self, udid: &str) -> Option<String> {
        let known = held(&self.known_names);
        known.all_loaded.then(|| known.display_name(udid)).flatten()
    }

    pub(super) async fn name_of(&self, udid: &str) -> Option<String> {
        if let Some(name) = self.cached_name_of(udid) {
            return Some(name);
        }
        let listed = simctl(&["list", "devices", "-j"], QUICK).await.ok()?;
        let parsed = simctl_devices(&listed).ok()?;
        let mut known = held(&self.known_names);
        known.devices = parsed
            .into_iter()
            .map(|device| {
                (device.udid.to_ascii_uppercase(), KnownDevice { name: device.name, runtime: device.runtime })
            })
            .collect();
        known.all_loaded = true;
        known.display_name(udid)
    }

    pub(super) async fn look(&self, udid: &str) -> Result<Rgb> {
        let turns = self.screen(udid).turns;
        let raw = self.capture(udid, "bmp").await?;
        let whole = tokio::task::spawn_blocking(move || bitmap(&raw)).await??;
        self.keep(udid, |screen| {
            if screen.turns == turns {
                screen.pixels = Some((whole.width, whole.height));
            }
        });
        Ok(whole)
    }

    pub(super) async fn screenshot(&self, udid: &str) -> Result<Vec<u8>> {
        self.capture(udid, "png").await
    }

    /// The simulator's screen as a file of the type `form`.
    async fn capture(&self, udid: &str, form: &str) -> Result<Vec<u8>> {
        let primary = self.screen(udid).primary;
        match captured(udid, form, primary).await {
            Err(why) if !primary && why.to_string().contains(AMBIGUOUS) => {
                self.keep(udid, |screen| screen.primary = true);
                captured(udid, form, true).await
            }
            taken => taken,
        }
    }

    pub(super) async fn touch(&self, udid: &str, touch: Touch) -> Result<()> {
        let gesture = match touch {
            Touch::Tap { at } => Gesture::Tap(point(at, self.points(udid).await?)),
            Touch::Hold { at, duration_ms } => {
                Gesture::Hold(point(at, self.points(udid).await?), hold_duration(duration_ms))
            }
            Touch::Swipe { from, to } => {
                let screen = self.points(udid).await?;
                Gesture::Swipe(point(from, screen), point(to, screen))
            }
            Touch::Drag { from, to, hold_ms } => {
                let screen = self.points(udid).await?;
                Gesture::Drag(point(from, screen), point(to, screen), hold_duration(hold_ms))
            }
            Touch::Button { button } => match button {
                SimulatorButton::Home => Gesture::Home,
                SimulatorButton::AppSwitcher => Gesture::AppSwitcher,
                SimulatorButton::Lock => Gesture::Lock,
                SimulatorButton::Rotate => {
                    if self.screen(udid).pixels.is_none() {
                        self.look(udid).await?;
                    }
                    self.screen(udid).turn()
                }
                SimulatorButton::Appearance => return change_appearance(udid).await,
                SimulatorButton::Back => bail!(NO_BACK),
            },
        };
        let Some(toucher) = Toucher::on(std::env::var_os("PATH")) else { bail!(NEEDS_AXE) };
        let limit = match gesture {
            Gesture::Hold(_, duration) => CAPTURE + duration,
            Gesture::Drag(_, _, hold) => CAPTURE + hold + DRAG_DURATION,
            _ => CAPTURE,
        };
        let (program, args) = toucher.command(udid, gesture).context(NEEDS_AXE)?;
        let done = run(program, &args, limit).await.map(drop);
        if !matches!(gesture, Gesture::Rotate { .. }) {
            return done;
        }
        self.keep(udid, |screen| {
            screen.pixels = None;
            screen.turns = screen.turns.wrapping_add(1);
        });
        match done {
            Err(why) if why.to_string().contains(DID_NOT_TURN) => bail!(APP_STAYS),
            done => done,
        }
    }

    async fn points(&self, udid: &str) -> Result<(u32, u32)> {
        let known = self.screen(udid);
        let (width, height) = match known.pixels {
            Some(pixels) => pixels,
            None => self.look(udid).await.map(|whole| (whole.width, whole.height))?,
        };
        let scale = match known.scale {
            Some(scale) => scale,
            None => {
                let said = simctl(&["getenv", udid, "SIMULATOR_MAINSCREEN_SCALE"], QUICK).await?;
                let scale = said.trim().parse::<f64>().ok().filter(|scale| *scale >= 1.0);
                let scale = scale.context("The iOS simulator did not say how large its screen is.")?;
                self.keep(udid, |screen| screen.scale = Some(scale));
                scale
            }
        };
        let points = |pixels: u32| (f64::from(pixels) / scale).round() as u32;
        Ok((points(width), points(height)))
    }
}

impl Toucher {
    fn on(path: Option<OsString>) -> Option<Toucher> {
        let path = path?;
        let found = |name: &str| std::env::split_paths(&path).map(|folder| folder.join(name)).find(|at| at.is_file());
        found("axe").map(Toucher::Axe).or_else(|| found("idb").map(Toucher::Idb))
    }

    /// The program and its arguments that make `gesture`. None where only AXe can, and this is not it.
    fn command(&self, udid: &str, gesture: Gesture) -> Option<(&OsStr, Vec<String>)> {
        let (program, said) = match (self, gesture) {
            (Toucher::Axe(axe), Gesture::Tap((x, y))) => (axe, format!("tap -x {x} -y {y} {SELECTED}")),
            (Toucher::Axe(axe), Gesture::Hold((x, y), duration)) => {
                let hold = seconds(duration);
                (axe, format!("touch -x {x} -y {y} --down --up --delay {hold} {SELECTED}"))
            }
            (Toucher::Axe(axe), Gesture::Swipe((x, y), (to_x, to_y))) => {
                let swipe = format!("swipe --start-x {x} --start-y {y} --end-x {to_x} --end-y {to_y}");
                (axe, format!("{swipe} --duration {SWIPE_SECONDS} {SELECTED}"))
            }
            (Toucher::Axe(axe), Gesture::Drag((x, y), (to_x, to_y), hold)) => {
                let hold = seconds(hold);
                let drag = format!("drag --start-x {x} --start-y {y} --end-x {to_x} --end-y {to_y}");
                (axe, format!("{drag} --hold {hold} --duration {DRAG_SECONDS} {SELECTED}"))
            }
            (Toucher::Axe(axe), Gesture::Home) => (axe, format!("button home {SELECTED}")),
            (Toucher::Axe(axe), Gesture::AppSwitcher) => {
                return Some((axe.as_os_str(), owned(HOME_TWICE.into_iter().chain(["--udid", udid]))));
            }
            (Toucher::Axe(axe), Gesture::Lock) => (axe, format!("button lock {SELECTED}")),
            (Toucher::Axe(axe), Gesture::Rotate { back }) => {
                (axe, format!("rotate {} --timeout {TURN_SECONDS}", if back { "right" } else { "left" }))
            }
            (Toucher::Idb(idb), Gesture::Tap((x, y))) => (idb, format!("ui tap {x} {y}")),
            (Toucher::Idb(idb), Gesture::Hold((x, y), duration)) => {
                let hold = seconds(duration);
                (idb, format!("ui tap {x} {y} --duration {hold}"))
            }
            (Toucher::Idb(idb), Gesture::Swipe((x, y), (to_x, to_y))) => {
                (idb, format!("ui swipe {x} {y} {to_x} {to_y} --duration {SWIPE_SECONDS}"))
            }
            (Toucher::Idb(idb), Gesture::Drag((x, y), (to_x, to_y), hold)) => {
                let total = seconds(hold + DRAG_DURATION);
                (idb, format!("ui swipe {x} {y} {to_x} {to_y} --duration {total}"))
            }
            (Toucher::Idb(idb), Gesture::Home) => (idb, "ui button HOME".to_owned()),
            (Toucher::Idb(idb), Gesture::Lock) => (idb, "ui button LOCK".to_owned()),
            (Toucher::Idb(_), Gesture::AppSwitcher | Gesture::Rotate { .. }) => return None,
        };
        Some((program.as_os_str(), owned(said.split_whitespace().chain(["--udid", udid]))))
    }
}

fn owned<'a>(words: impl Iterator<Item = &'a str>) -> Vec<String> {
    words.map(str::to_owned).collect()
}

fn seconds(duration: Duration) -> String {
    let whole = duration.as_secs();
    let millis = duration.subsec_millis();
    if millis == 0 {
        return format!("{whole}.0");
    }
    let frac = format!("{millis:03}");
    format!("{whole}.{}", frac.trim_end_matches('0'))
}

async fn run<S: AsRef<OsStr>>(program: &OsStr, args: &[S], limit: Duration) -> Result<String> {
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null()).kill_on_drop(true);
    let done = tokio::time::timeout(limit, command.output()).await.map_err(|_| anyhow!(SLOW))??;
    if !done.status.success() {
        let said = String::from_utf8_lossy(&done.stderr).trim().to_owned();
        let program = std::path::Path::new(program).file_name().unwrap_or(program).to_string_lossy();
        bail!("{program} answered: {said}")
    }
    Ok(String::from_utf8_lossy(&done.stdout).into_owned())
}

async fn simctl(args: &[&str], limit: Duration) -> Result<String> {
    let args: Vec<&str> = std::iter::once("simctl").chain(args.iter().copied()).collect();
    run(OsStr::new("xcrun"), &args, limit).await
}

async fn change_appearance(udid: &str) -> Result<()> {
    let shown = simctl(&["ui", udid, "appearance"], QUICK).await?;
    let other = if shown.trim() == "dark" { "light" } else { "dark" };
    simctl(&["ui", udid, "appearance", other], QUICK).await.map(drop)
}

async fn captured(udid: &str, form: &str, primary: bool) -> Result<Vec<u8>> {
    static TAKEN: AtomicU64 = AtomicU64::new(0);
    let taken = TAKEN.fetch_add(1, Ordering::Relaxed);
    let file = std::env::temp_dir().join(format!("icebow-simulator-{}-{taken}.{form}", std::process::id()));
    struct RemoveOnDrop(std::path::PathBuf);
    impl Drop for RemoveOnDrop {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _cleanup = RemoveOnDrop(file.clone());
    let path = file.to_string_lossy();
    let form = format!("--type={form}");
    let mut args = vec!["io", udid, "screenshot", &form];
    if primary {
        args.push("--display=primary");
    }
    args.push(&path);
    simctl(&args, CAPTURE).await?;
    Ok(tokio::fs::read(&file).await?)
}

fn runtime_label(runtime: &str) -> Option<String> {
    let rest = runtime.strip_prefix(RUNTIME_PREFIX)?;
    let (os, version) = rest.split_once('-')?;
    if os.is_empty() || version.is_empty() {
        return None;
    }
    let os = if os.eq_ignore_ascii_case("xrOS") { "visionOS" } else { os };
    Some(format!("{os} {}", version.replace('-', ".")))
}

fn disambiguated_name(name: &str, runtime: Option<&str>, duplicate: bool) -> String {
    match (duplicate, runtime) {
        (true, Some(runtime)) => format!("{name} ({runtime})"),
        _ => name.to_owned(),
    }
}

fn simctl_devices(listed: &str) -> Result<Vec<SimDevice>> {
    let listed: Value = serde_json::from_str(listed)?;
    let runtimes = listed.get("devices").and_then(Value::as_object).context("simctl listed no devices")?;
    let mut devices = Vec::new();
    for (runtime, entries) in runtimes {
        let label = runtime_label(runtime);
        let ios = runtime.starts_with(IOS);
        for device in entries.as_array().into_iter().flatten() {
            let said = |key: &str| device.get(key).and_then(Value::as_str);
            let (Some(udid), Some(name), Some(state)) = (said("udid"), said("name"), said("state")) else {
                continue;
            };
            let trimmed = name.trim();
            if trimmed.is_empty() {
                continue;
            }
            devices.push(SimDevice {
                udid: udid.to_owned(),
                name: trimmed.to_owned(),
                runtime: label.clone(),
                ios,
                booted: state == "Booted",
            });
        }
    }
    Ok(devices)
}

fn booted(listed: &str) -> Result<Vec<SimDevice>> {
    Ok(simctl_devices(listed)?.into_iter().filter(|device| device.booted).collect())
}

#[cfg(test)]
fn device_names(listed: &str) -> Result<HashMap<String, String>> {
    let parsed = simctl_devices(listed)?;
    let known = KnownNames {
        all_loaded: true,
        devices: parsed
            .into_iter()
            .map(|device| {
                (device.udid.to_ascii_uppercase(), KnownDevice { name: device.name, runtime: device.runtime })
            })
            .collect(),
    };
    Ok(known.devices.keys().filter_map(|udid| Some((udid.clone(), known.display_name(udid)?))).collect())
}

fn simulators_running() -> BTreeSet<String> {
    let mut name = [0_u8; 64];
    let mut arguments = Vec::new();
    let mut running = BTreeSet::new();
    for pid in pids() {
        let length = unsafe { proc_name(pid, name.as_mut_ptr().cast(), name.len() as u32) };
        if usize::try_from(length).ok().and_then(|length| name.get(..length)) != Some(LAUNCHD) {
            continue;
        }
        if arguments.is_empty() {
            arguments = vec![0_u8; most_arguments()];
        }
        let mut size = arguments.len();
        let asked = [CTL_KERN, KERN_PROCARGS2, pid];
        let read = unsafe { sysctl(asked.as_ptr(), 3, arguments.as_mut_ptr().cast(), &mut size, std::ptr::null(), 0) };
        if read == 0
            && let Some(udid) = udid(&arguments[..size.min(arguments.len())])
        {
            running.insert(udid);
        }
    }
    running
}

fn pids() -> Vec<c_int> {
    let count = unsafe { proc_listallpids(std::ptr::null_mut(), 0) };
    let Ok(count) = usize::try_from(count) else { return Vec::new() };
    let mut pids: Vec<c_int> = vec![0; count + 64];
    let room = c_int::try_from(pids.len() * size_of::<c_int>()).unwrap_or(c_int::MAX);
    let found = unsafe { proc_listallpids(pids.as_mut_ptr().cast(), room) };
    pids.truncate(usize::try_from(found).unwrap_or(0));
    pids
}

fn most_arguments() -> usize {
    let mut most: c_int = 0;
    let mut size = size_of::<c_int>();
    let asked = [CTL_KERN, KERN_ARGMAX];
    let read = unsafe { sysctl(asked.as_ptr(), 2, (&mut most as *mut c_int).cast(), &mut size, std::ptr::null(), 0) };
    usize::try_from(most).ok().filter(|_| read == 0).unwrap_or(1 << 20)
}

fn udid(arguments: &[u8]) -> Option<String> {
    let count = usize::try_from(i32::from_ne_bytes(arguments.get(..4)?.try_into().ok()?)).ok()?;
    if count < 2 {
        return None;
    }
    // KERN_PROCARGS2 stores `[argc: i32, exec_path\0, padding\0*, argv[0]\0, ..., argv[argc-1]\0, envp...]`.
    // Bounding to `1 + count` non-empty NUL-delimited strings guarantees we inspect only `argv` and never `envp`.
    arguments[4..].split(|byte| *byte == 0).filter(|word| !word.is_empty()).take(1 + count).skip(2).find_map(|word| {
        let arg = std::str::from_utf8(word).ok()?;
        let (_, inside) = arg.split_once(DEVICES)?;
        inside.split('/').next().filter(|udid| !udid.is_empty()).map(str::to_owned)
    })
}

fn bitmap(raw: &[u8]) -> Result<Rgb> {
    let word = |at: usize| raw.get(at..at + 4).map(|four| i32::from_le_bytes([four[0], four[1], four[2], four[3]]));
    let half = |at: usize| raw.get(at..at + 2).map(|two| u16::from_le_bytes([two[0], two[1]]));
    let (Some(b"BM"), Some(start), Some(width), Some(height), Some(32), Some(0 | 3)) =
        (raw.get(..2), word(10), word(18), word(22), half(28), word(30))
    else {
        bail!("The simulator\u{2019}s picture of its screen is in a form Icebow does not read.")
    };
    let (Ok(start), Ok(width @ 1..)) = (usize::try_from(start), usize::try_from(width)) else {
        bail!("The simulator\u{2019}s picture of its screen is in a form Icebow does not read.")
    };
    let rows = height.unsigned_abs() as usize;
    let row = width.checked_mul(4).context("The simulator\u{2019}s picture is too large.")?;
    let total = row.checked_mul(rows).context("The simulator\u{2019}s picture is too large.")?;
    let end = start.checked_add(total).context("The simulator\u{2019}s picture is too large.")?;
    let Some(pixels) = raw.get(start..end).filter(|_| rows > 0) else {
        bail!("The simulator\u{2019}s picture of its screen was cut short.")
    };
    let out_len = width
        .checked_mul(rows)
        .and_then(|n| n.checked_mul(3))
        .context("The simulator\u{2019}s picture is too large.")?;
    let mut data = Vec::with_capacity(out_len);
    for y in 0..rows {
        let from = if height < 0 { y } else { rows - 1 - y };
        for [blue, green, red, _] in pixels[from * row..(from + 1) * row].as_chunks::<4>().0 {
            data.extend_from_slice(&[*red, *green, *blue]);
        }
    }
    Ok(Rgb { width: width as u32, height: rows as u32, data })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    const LISTED: &str = r#"{
      "devices" : {
        "com.apple.CoreSimulator.SimRuntime.iOS-26-5" : [
          { "udid" : "73933C58-B955-4A60-8B13-33B846943398", "state" : "Booted", "name" : "iPad Pro 11-inch (M5)" },
          { "udid" : "66ECF9AE-BBEB-4672-9F9C-5D3B187C2504", "state" : "Shutdown", "name" : "iPhone 17 Pro" }
        ],
        "com.apple.CoreSimulator.SimRuntime.watchOS-26-0" : [
          { "udid" : "0B1D7A52-77E4-4B47-9D3B-6C4B1C1E2F30", "state" : "Booted", "name" : "Apple Watch Ultra 3" }
        ]
      }
    }"#;

    fn arguments(words: &[&str]) -> Vec<u8> {
        let mut raw = i32::try_from(words.len() - 1).unwrap().to_ne_bytes().to_vec();
        for (at, word) in words.iter().enumerate() {
            raw.extend_from_slice(word.as_bytes());
            raw.extend_from_slice(if at == 0 { b"\0\0\0\0" } else { b"\0" });
        }
        raw.extend_from_slice(b"HOME=/Users/ada\0");
        raw
    }

    fn bmp(width: i32, height: i32, pixels: &[[u8; 4]]) -> Vec<u8> {
        let mut raw = b"BM".to_vec();
        for word in [0_i32, 0, 54, 40, width, height] {
            raw.extend_from_slice(&word.to_le_bytes());
        }
        raw.extend_from_slice(&1_u16.to_le_bytes());
        raw.extend_from_slice(&32_u16.to_le_bytes());
        raw.extend_from_slice(&[0; 24]);
        pixels.iter().for_each(|pixel| raw.extend_from_slice(pixel));
        raw
    }

    fn folder_with(programs: &[&str]) -> PathBuf {
        static MADE: AtomicU64 = AtomicU64::new(0);
        let made = MADE.fetch_add(1, Ordering::Relaxed);
        let folder = std::env::temp_dir().join(format!("icebow-touchers-{}-{made}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        programs.iter().for_each(|program| std::fs::write(folder.join(program), "").unwrap());
        folder
    }

    #[test]
    fn simctl_s_booted_devices_are_read_and_those_of_ios_told_apart() {
        let ipad = SimDevice {
            udid: "73933C58-B955-4A60-8B13-33B846943398".into(),
            name: "iPad Pro 11-inch (M5)".into(),
            runtime: Some("iOS 26.5".into()),
            ios: true,
            booted: true,
        };
        let watch = SimDevice {
            udid: "0B1D7A52-77E4-4B47-9D3B-6C4B1C1E2F30".into(),
            name: "Apple Watch Ultra 3".into(),
            runtime: Some("watchOS 26.0".into()),
            ios: false,
            booted: true,
        };
        assert_eq!(booted(LISTED).unwrap(), vec![ipad, watch]);
        assert!(booted("{}").is_err());

        let all = device_names(LISTED).unwrap();
        assert_eq!(all.get("73933C58-B955-4A60-8B13-33B846943398").map(String::as_str), Some("iPad Pro 11-inch (M5)"));
        assert_eq!(all.get("66ECF9AE-BBEB-4672-9F9C-5D3B187C2504").map(String::as_str), Some("iPhone 17 Pro"));
        assert_eq!(all.get("0B1D7A52-77E4-4B47-9D3B-6C4B1C1E2F30").map(String::as_str), Some("Apple Watch Ultra 3"));
    }

    #[test]
    fn same_named_simulators_on_different_os_versions_include_the_os_version() {
        let clashing = r#"{
          "devices" : {
            "com.apple.CoreSimulator.SimRuntime.iOS-26-5" : [
              { "udid" : "73933C58-B955-4A60-8B13-33B846943398", "state" : "Booted", "name" : "iPad Pro 11-inch (M5)" },
              { "udid" : "66ECF9AE-BBEB-4672-9F9C-5D3B187C2504", "state" : "Booted", "name" : "iPhone 17 Pro" }
            ],
            "com.apple.CoreSimulator.SimRuntime.iOS-18-4" : [
              { "udid" : "11111111-2222-3333-4444-555555555555", "state" : "Shutdown", "name" : "iPhone 17 Pro" }
            ],
            "com.apple.CoreSimulator.SimRuntime.xrOS-2-0" : [
              { "udid" : "22222222-3333-4444-5555-666666666666", "state" : "Shutdown", "name" : "Apple Vision Pro" }
            ]
          }
        }"#;
        let names = device_names(clashing).unwrap();
        assert_eq!(
            names.get("73933C58-B955-4A60-8B13-33B846943398").map(String::as_str),
            Some("iPad Pro 11-inch (M5)"),
            "unique names stay unadorned"
        );
        assert_eq!(
            names.get("66ECF9AE-BBEB-4672-9F9C-5D3B187C2504").map(String::as_str),
            Some("iPhone 17 Pro (iOS 26.5)")
        );
        assert_eq!(
            names.get("11111111-2222-3333-4444-555555555555").map(String::as_str),
            Some("iPhone 17 Pro (iOS 18.4)")
        );
        assert_eq!(names.get("22222222-3333-4444-5555-666666666666").map(String::as_str), Some("Apple Vision Pro"));
        assert_eq!(runtime_label("com.apple.CoreSimulator.SimRuntime.xrOS-2-0").as_deref(), Some("visionOS 2.0"));
    }

    #[test]
    fn a_booted_simulator_is_known_by_the_udid_in_its_launchd_s_bootstrap() {
        let bootstrap = "/Users/ada/Library/Developer/CoreSimulator/Devices/80768413-0B24-44FE-9070-DD013F7AF76B/data/var/run/launchd_bootstrap.plist";
        let booted = arguments(&["/Library/Developer/CoreSimulator/launchd_sim", "launchd_sim", bootstrap]);
        assert_eq!(udid(&booted).as_deref(), Some("80768413-0B24-44FE-9070-DD013F7AF76B"));
        let preview =
            "/Users/ada/Library/Developer/Xcode/UserData/Previews/Simulator Devices/5A3C/data/launchd_bootstrap.plist";
        assert_eq!(udid(&arguments(&["/sim/launchd_sim", "launchd_sim", preview])), None);
        assert_eq!(udid(&arguments(&["/sim/launchd_sim", "launchd_sim"])), None);
        assert_eq!(udid(&[1, 0]), None);
    }

    #[test]
    fn axe_is_chosen_before_idb_and_neither_without_them() {
        let (both, only_idb, none) = (folder_with(&["idb", "axe"]), folder_with(&["idb"]), folder_with(&[]));
        let path = |folders: &[&Path]| Some(std::env::join_paths(folders).unwrap());
        assert_eq!(Toucher::on(path(&[&none, &both])), Some(Toucher::Axe(both.join("axe"))));
        assert_eq!(Toucher::on(path(&[&only_idb, &both])), Some(Toucher::Axe(both.join("axe"))));
        assert_eq!(Toucher::on(path(&[&only_idb])), Some(Toucher::Idb(only_idb.join("idb"))));
        assert_eq!(Toucher::on(path(&[&none])), None);
        assert_eq!(Toucher::on(None), None);
        [both, only_idb, none].iter().for_each(|folder| std::fs::remove_dir_all(folder).unwrap());
    }

    #[test]
    fn a_tap_a_hold_a_swipe_and_home_are_said_to_axe_in_points() {
        let axe = Toucher::Axe("/opt/homebrew/bin/axe".into());
        let said = |gesture| axe.command("80768413", gesture).unwrap().1.join(" ");
        assert_eq!(axe.command("80768413", Gesture::Home).unwrap().0, OsStr::new("/opt/homebrew/bin/axe"));
        assert_eq!(said(Gesture::Tap((201, 437))), "tap -x 201 -y 437 --input-mode selected --udid 80768413");
        assert_eq!(
            said(Gesture::Hold((201, 437), Duration::from_millis(900))),
            "touch -x 201 -y 437 --down --up --delay 0.9 --input-mode selected --udid 80768413"
        );
        assert_eq!(
            said(Gesture::Hold((201, 437), Duration::from_secs(2))),
            "touch -x 201 -y 437 --down --up --delay 2.0 --input-mode selected --udid 80768413"
        );
        assert_eq!(
            said(Gesture::Swipe((201, 600), (201, 200))),
            "swipe --start-x 201 --start-y 600 --end-x 201 --end-y 200 --duration 0.3 --input-mode selected --udid 80768413"
        );
        assert_eq!(
            said(Gesture::Drag((201, 600), (80, 200), Duration::from_millis(600))),
            "drag --start-x 201 --start-y 600 --end-x 80 --end-y 200 --hold 0.6 --duration 0.6 --input-mode selected --udid 80768413"
        );
        assert_eq!(said(Gesture::Home), "button home --input-mode selected --udid 80768413");
        assert_eq!(said(Gesture::Lock), "button lock --input-mode selected --udid 80768413");
        assert_eq!(said(Gesture::Rotate { back: false }), "rotate left --timeout 4 --udid 80768413");
        assert_eq!(said(Gesture::Rotate { back: true }), "rotate right --timeout 4 --udid 80768413");
        let switcher = axe.command("80768413", Gesture::AppSwitcher).unwrap().1;
        let twice = ["--step", "button home", "--step", "button home"];
        assert_eq!(switcher, [&["batch", "--input-mode", "selected"][..], &twice, &["--udid", "80768413"]].concat());
    }

    #[test]
    fn a_device_shown_on_its_side_turns_back_and_any_other_goes_on_its_side() {
        let shown = |pixels| Screen { pixels: Some(pixels), ..Screen::default() }.turn();
        assert_eq!(shown((1206, 2622)), Gesture::Rotate { back: false });
        assert_eq!(shown((2622, 1206)), Gesture::Rotate { back: true });
    }

    #[test]
    fn a_tap_a_hold_a_swipe_and_home_are_said_to_idb_in_points() {
        let idb = Toucher::Idb("/usr/local/bin/idb".into());
        let said = |gesture| idb.command("80768413", gesture).unwrap().1.join(" ");
        assert_eq!(said(Gesture::Tap((201, 437))), "ui tap 201 437 --udid 80768413");
        assert_eq!(
            said(Gesture::Hold((201, 437), Duration::from_millis(1250))),
            "ui tap 201 437 --duration 1.25 --udid 80768413"
        );
        assert_eq!(
            said(Gesture::Swipe((201, 600), (201, 200))),
            "ui swipe 201 600 201 200 --duration 0.3 --udid 80768413"
        );
        assert_eq!(
            said(Gesture::Drag((201, 600), (80, 200), Duration::from_millis(600))),
            "ui swipe 201 600 80 200 --duration 1.2 --udid 80768413"
        );
        assert_eq!(said(Gesture::Home), "ui button HOME --udid 80768413");
        assert_eq!(said(Gesture::Lock), "ui button LOCK --udid 80768413");
        assert_eq!(idb.command("80768413", Gesture::Rotate { back: false }), None, "idb cannot turn a simulator");
        assert_eq!(idb.command("80768413", Gesture::AppSwitcher), None);
    }

    #[test]
    fn a_bitmap_is_read_from_the_top_or_the_bottom_row() {
        let (blue, red) = ([255, 0, 0, 255], [0, 0, 255, 255]);
        let top_down = bitmap(&bmp(2, -1, &[blue, red])).unwrap();
        assert_eq!((top_down.width, top_down.height, top_down.data), (2, 1, vec![0, 0, 255, 255, 0, 0]));
        let bottom_up = bitmap(&bmp(1, 2, &[blue, red])).unwrap();
        assert_eq!(bottom_up.data, vec![255, 0, 0, 0, 0, 255]);
        assert!(bitmap(&bmp(2, 2, &[blue])).is_err());
        assert!(bitmap(b"PNG").is_err());
    }
}
