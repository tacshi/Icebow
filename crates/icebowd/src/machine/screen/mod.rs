use std::{
    sync::{Arc, Mutex, OnceLock, PoisonError, mpsc},
    time::Duration,
};

use anyhow::{Result, anyhow};
use icebow_proto::{Area, ClipboardContent, Key, KeyModifiers, MouseButton, PasswordAsk, Picture, PointerPhase};
use tokio::{
    sync::{Notify, oneshot},
    time::{Instant, sleep, sleep_until},
};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos::{self as system, password};
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as system;
#[cfg(any(windows, test))]
mod windows_ipc;
#[cfg(windows)]
mod windows_service;

#[cfg(any(target_os = "macos", windows))]
pub(super) const PROMPT_CACHE_TTL: Duration = Duration::from_millis(500);
#[cfg(any(target_os = "macos", windows))]
pub(super) const MAX_CLIPBOARD_BYTES: usize = 512 * 1024;

/// How long after a prompt is first found to look whether it is still there.
const SETTLES: Duration = Duration::from_secs(2);
/// How long the system may take to show a dialog a program just asked for, and how often it is
/// looked for until then.
const SHOWS_WITHIN: Duration = Duration::from_secs(3);
const OFTEN: Duration = Duration::from_millis(400);

/// Whether this computer's system is asking to allow something, and whether it keeps the prompt
/// for a person at the computer (as Windows does for UAC and elevated prompts).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
pub(crate) enum Asking {
    #[default]
    No,
    /// Visible and answerable from a remote device (e.g. macOS TCC, Windows SmartScreen).
    Remote,
    /// Must be answered by a person at the computer (e.g. Windows UAC or elevated prompts).
    AtComputer,
}

impl Asking {
    pub(crate) fn is_asking(self) -> bool {
        self != Self::No
    }

    pub(crate) fn at_computer(self) -> bool {
        self == Self::AtComputer
    }
}

/// What this computer's system asks now, and how often that came to be another: whoever missed that one
/// prompt went, and the next came, still tells them apart.
#[derive(Default)]
pub(crate) struct Prompts(Mutex<(Asking, u64)>);

impl Prompts {
    /// Notes what it asks now, and returns whether that is another than before.
    pub(crate) fn note(&self, asking: Asking) -> bool {
        let mut now = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let changed = now.0 != asking;
        *now = (asking, now.1 + u64::from(changed));
        changed
    }

    pub(crate) fn now(&self) -> (Asking, u64) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What two looks in a row for a prompt come to. A prompt is told of once both find it, so that one
/// that closes by itself, or is answered at the computer right away, calls nobody; that it is gone
/// is told at once.
#[derive(Default)]
struct Looks {
    found: Asking,
    told: Asking,
}

impl Looks {
    fn take(&mut self, now: Asking) {
        if now == Asking::No || now == self.found {
            self.told = now;
        }
        self.found = now;
    }

    /// How long to wait for the next look, when looks are `pace` apart.
    fn wait(&self, pace: Duration) -> Duration {
        if self.found == self.told { pace } else { pace.min(SETTLES) }
    }
}

/// Whether this host can show its computer's screen to a device elsewhere, and act on it.
pub(crate) fn shown() -> bool {
    system::shown()
}

/// Whether this computer is locked, where its system tells.
pub(crate) fn locked() -> Option<bool> {
    shown().then(system::locked)
}

/// Whether the Windows `IcebowScreen` SYSTEM helper service is installed, running, and authorized
/// for this host binary (used to enable UAC Secure Desktop, elevated windows, and lock screen).
#[cfg(windows)]
pub(crate) fn helper_ready() -> bool {
    windows_service::probe_now()
}

#[cfg(windows)]
pub(crate) fn request_install_helper() -> Result<()> {
    windows_service::request_install_elevated()
}

#[cfg(windows)]
pub fn install_helper(host_exe: Option<&std::path::Path>, user_sid: Option<&str>) -> Result<String> {
    windows_service::install(host_exe, user_sid)
}

#[cfg(windows)]
pub fn uninstall_helper() -> Result<String> {
    windows_service::uninstall()
}

#[cfg(windows)]
pub fn helper_status() -> String {
    windows_service::status()
}

#[cfg(windows)]
pub fn run_service() -> Result<()> {
    windows_service::run_service()
}

#[cfg(windows)]
pub fn run_helper(pipe_name: &str) -> Result<()> {
    windows_service::run_helper(pipe_name, windows::elevated_worker())
}

#[cfg(not(windows))]
pub fn install_helper(_host_exe: Option<&std::path::Path>, _user_sid: Option<&str>) -> Result<String> {
    anyhow::bail!("The screen service is only used on Windows.")
}

#[cfg(not(windows))]
pub fn uninstall_helper() -> Result<String> {
    anyhow::bail!("The screen service is only used on Windows.")
}

#[cfg(not(windows))]
pub fn helper_status() -> String {
    "The screen service is only used on Windows.".to_owned()
}

#[cfg(not(windows))]
pub fn run_service() -> Result<()> {
    anyhow::bail!("The screen service is only used on Windows.")
}

#[cfg(not(windows))]
pub fn run_helper(_pipe_name: &str) -> Result<()> {
    anyhow::bail!("The screen helper is only used on Windows.")
}

/// Made only where the screen is shown.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
pub(crate) enum LookOutcome {
    Picture(Picture),
    Unchanged { clipboard_seq: Option<u64> },
}

pub(crate) enum Act {
    Look { display: usize, view: Option<Area>, width: u32, since: Option<u64>, quality: Option<u8> },
}

pub(crate) enum Input {
    Click { display: usize, x: f64, y: f64, button: MouseButton, clicks: u8 },
    Pointer { display: usize, x: f64, y: f64, phase: PointerPhase, button: MouseButton },
    Scroll { display: usize, x: f64, y: f64, dx: f64, dy: f64 },
    Type(String),
    Press { key: Key, modifiers: KeyModifiers },
    Hotkey { key: String, modifiers: KeyModifiers },
    ClipboardSet { text: String, paste: bool },
    GivePassword { window: u64, password: String },
    CancelPrompt { window: u64 },
    ReleasePointers,
}

impl Input {
    fn is_coalescible_drag(&self) -> Option<MouseButton> {
        match self {
            Self::Pointer { phase: PointerPhase::Drag, button, .. } => Some(*button),
            _ => None,
        }
    }
}

struct InputQueue<T> {
    send: mpsc::Sender<(T, oneshot::Sender<Result<()>>)>,
}

impl<T: Send + 'static> InputQueue<T> {
    fn start(
        mut run: impl FnMut(T) -> Result<()> + Send + 'static,
        coalesce: impl Fn(&T, &T) -> bool + Send + 'static,
    ) -> Self {
        let (send, recv) = mpsc::channel::<(T, oneshot::Sender<Result<()>>)>();
        std::thread::Builder::new()
            .name("icebow-screen-input".into())
            .spawn(move || {
                let mut buffered: Option<(T, oneshot::Sender<Result<()>>)> = None;
                loop {
                    let Some((mut item, mut reply)) = buffered.take().or_else(|| recv.recv().ok()) else {
                        break;
                    };
                    // Coalesce consecutive in-flight drag moves for the same button so high-rate
                    // pointer streams never build up lag while keeping all other actions strict FIFO.
                    while let Ok((next_item, next_reply)) = recv.try_recv() {
                        if coalesce(&item, &next_item) {
                            let _ = reply.send(Ok(()));
                            item = next_item;
                            reply = next_reply;
                        } else {
                            buffered = Some((next_item, next_reply));
                            break;
                        }
                    }
                    let _ = reply.send(run(item));
                }
            })
            .expect("screen input thread");
        Self { send }
    }

    fn enqueue(&self, item: T) -> oneshot::Receiver<Result<()>> {
        let (reply, done) = oneshot::channel();
        if self.send.send((item, reply)).is_err() {
            let (err_tx, err_rx) = oneshot::channel();
            let _ = err_tx.send(Err(anyhow!("Screen input worker stopped.")));
            return err_rx;
        }
        done
    }
}

/// Enqueues a screen input action synchronously so back-to-back actions (such as typing a
/// lock-screen password followed by Return, or setting clipboard followed by Paste) execute in
/// strict FIFO order without interleaving, while coalescing stale intermediate drag coordinates.
pub(crate) fn enqueue_input(input: Input) -> oneshot::Receiver<Result<()>> {
    static QUEUE: OnceLock<InputQueue<Input>> = OnceLock::new();
    QUEUE
        .get_or_init(|| {
            InputQueue::start(
                |input| match input {
                    Input::Click { display, x, y, button, clicks } => system::click(display, x, y, button, clicks),
                    Input::Pointer { display, x, y, phase, button } => system::pointer(display, x, y, phase, button),
                    Input::Scroll { display, x, y, dx, dy } => system::scroll(display, x, y, dx, dy),
                    Input::Type(text) => system::type_text(&text),
                    Input::Press { key, modifiers } => system::press(key, modifiers),
                    Input::Hotkey { key, modifiers } => system::hotkey(&key, modifiers),
                    Input::ClipboardSet { text, paste } => system::clipboard_set(&text, paste),
                    Input::GivePassword { window, password } => password::give(window, &password),
                    Input::CancelPrompt { window } => password::cancel(window),
                    Input::ReleasePointers => system::release_pointers(),
                },
                |prev, next| {
                    prev.is_coalescible_drag().is_some() && prev.is_coalescible_drag() == next.is_coalescible_drag()
                },
            )
        })
        .enqueue(input)
}

pub(crate) async fn act(act: Act) -> Result<LookOutcome> {
    tokio::task::spawn_blocking(move || match act {
        Act::Look { display, view, width, since, quality } => system::look(display, view, width, since, quality),
    })
    .await?
}

pub(crate) async fn clipboard_get() -> Result<ClipboardContent> {
    tokio::task::spawn_blocking(system::clipboard_get).await?
}

/// Fast exact FNV-1a hash over captured frame pixels and geometry, used to skip redundant JPEG
/// encoding and wire transfer when the screen has not changed.
#[cfg(any(target_os = "macos", windows))]
pub(super) fn hash_frame(pixels: &[u8], display: usize, view: Area, width: u32, height: u32) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mix = |h: &mut u64, v: u64| {
        *h ^= v;
        *h = h.wrapping_mul(0x0000_0100_0000_01b3);
    };
    mix(&mut hash, display as u64);
    mix(&mut hash, view.x.to_bits());
    mix(&mut hash, view.y.to_bits());
    mix(&mut hash, view.width.to_bits());
    mix(&mut hash, view.height.to_bits());
    mix(&mut hash, (u64::from(width) << 32) | u64::from(height));
    let (chunks, rem) = pixels.as_chunks::<8>();
    for chunk in chunks {
        mix(&mut hash, u64::from_le_bytes(*chunk));
    }
    if !rem.is_empty() {
        let mut tail = [0u8; 8];
        tail[..rem.len()].copy_from_slice(rem);
        mix(&mut hash, u64::from_le_bytes(tail));
    }
    hash
}

/// Whether the point (`x`, `y`) is in `area`: its top and left edges are, its bottom and right edges
/// belong to what lies beyond.
#[cfg(any(target_os = "macos", windows))]
fn holds(area: &Area, x: f64, y: f64) -> bool {
    (area.x..area.x + area.width).contains(&x) && (area.y..area.y + area.height).contains(&y)
}

/// The part of `view` on a display `width` by `height`, if a point or more of it is.
#[cfg(any(target_os = "macos", windows))]
fn inside(view: Area, width: f64, height: f64) -> Option<Area> {
    let x = view.x.clamp(0.0, width);
    let y = view.y.clamp(0.0, height);
    let right = (view.x + view.width).clamp(0.0, width);
    let bottom = (view.y + view.height).clamp(0.0, height);
    (right - x >= 1.0 && bottom - y >= 1.0).then_some(Area { x, y, width: right - x, height: bottom - y })
}

/// Looks for a prompt every `pace`, or not at all while it is `None` or no screen is shown yet, and tells `heard` how things
/// stand after each look, until `heard` returns false. A dialog that waits for the password is told
/// of at the first look, as it calls nobody: it is for a device already in use. `soon` has one
/// looked for at once and then often for a moment, as when a program starts to wait for it.
pub(crate) fn watch(
    soon: Arc<Notify>,
    pace: impl Fn() -> Option<Duration> + Send + 'static,
    heard: impl Fn(Asking, Option<PasswordAsk>) -> bool + Send + 'static,
) {
    if !cfg!(any(target_os = "macos", windows)) {
        return;
    }
    let look = || {
        let found = system::asking();
        (found, found.is_asking().then(password::ask).flatten())
    };
    tokio::spawn(keep_looking(look, shown, soon, pace, heard));
}

async fn keep_looking(
    look: impl Fn() -> (Asking, Option<PasswordAsk>) + Clone + Send + 'static,
    shown: impl Fn() -> bool,
    soon: Arc<Notify>,
    pace: impl Fn() -> Option<Duration>,
    heard: impl Fn(Asking, Option<PasswordAsk>) -> bool,
) {
    let mut looks = Looks::default();
    let mut last = Instant::now();
    let mut often_until = last;
    loop {
        let Some(pace) = shown().then(&pace).flatten() else {
            let found = std::mem::take(&mut looks).found;
            if found != Asking::No && !heard(Asking::No, None) {
                return;
            }
            sleep(Duration::from_secs(15)).await;
            continue;
        };
        let due = last + looks.wait(pace);
        let next = if Instant::now() < often_until { due.min(Instant::now() + OFTEN) } else { due };
        tokio::select! {
            () = sleep_until(next) => {}
            () = soon.notified() => often_until = Instant::now() + SHOWS_WITHIN,
        }
        let (found, password) = tokio::task::spawn_blocking(look.clone()).await.unwrap_or_default();
        let now = Instant::now();
        if password.is_some() {
            often_until = now;
        }
        // Looks that follow each other fast do not tell a prompt that stays from one that closes by
        // itself, so only what is gone counts before its time.
        if found == Asking::No || now >= due {
            looks.take(found);
            last = now;
        }
        if !heard(looks.told, password) {
            return;
        }
    }
}

/// Only a Mac has a dialog that takes the password from afar: Windows keeps its own for a person at
/// the computer.
#[cfg(not(target_os = "macos"))]
mod password {
    use anyhow::{Result, bail};
    use icebow_proto::PasswordAsk;

    const NOT_HERE: &str = "That computer does not take its password from another device.";

    pub(super) fn ask() -> Option<PasswordAsk> {
        None
    }

    pub(super) fn give(_: u64, _: &str) -> Result<()> {
        bail!(NOT_HERE)
    }

    pub(super) fn cancel(_: u64) -> Result<()> {
        bail!(NOT_HERE)
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod system {
    use anyhow::{Result, bail};
    use icebow_proto::{Area, ClipboardContent, Key, KeyModifiers, MouseButton, PointerPhase};

    use super::{Asking, LookOutcome};

    const NOT_YET: &str = "Icebow shows the screen of a Mac or a Windows PC, and not yet this computer\u{2019}s.";

    pub(super) fn shown() -> bool {
        false
    }

    pub(super) fn locked() -> bool {
        false
    }

    pub(super) fn look(_: usize, _: Option<Area>, _: u32, _: Option<u64>, _: Option<u8>) -> Result<LookOutcome> {
        bail!(NOT_YET)
    }

    pub(super) fn click(_: usize, _: f64, _: f64, _: MouseButton, _: u8) -> Result<()> {
        bail!(NOT_YET)
    }

    pub(super) fn pointer(_: usize, _: f64, _: f64, _: PointerPhase, _: MouseButton) -> Result<()> {
        bail!(NOT_YET)
    }

    pub(super) fn scroll(_: usize, _: f64, _: f64, _: f64, _: f64) -> Result<()> {
        bail!(NOT_YET)
    }

    pub(super) fn type_text(_: &str) -> Result<()> {
        bail!(NOT_YET)
    }

    pub(super) fn press(_: Key, _: KeyModifiers) -> Result<()> {
        bail!(NOT_YET)
    }

    pub(super) fn hotkey(_: &str, _: KeyModifiers) -> Result<()> {
        bail!(NOT_YET)
    }

    pub(super) fn clipboard_get() -> Result<ClipboardContent> {
        bail!(NOT_YET)
    }

    pub(super) fn clipboard_set(_: &str, _: bool) -> Result<()> {
        bail!(NOT_YET)
    }

    pub(super) fn release_pointers() -> Result<()> {
        Ok(())
    }

    pub(super) fn asking() -> Asking {
        Asking::No
    }
}

#[cfg(all(test, any(target_os = "macos", windows)))]
mod tests {
    use super::*;

    #[test]
    fn an_area_holds_its_top_left_and_not_its_far_edges() {
        let area = Area { x: 10.0, y: 20.0, width: 100.0, height: 50.0 };
        assert!(holds(&area, 10.0, 20.0) && holds(&area, 109.5, 69.5));
        assert!(!holds(&area, 110.0, 30.0) && !holds(&area, 50.0, 70.0) && !holds(&area, 9.0, 30.0));
    }

    #[test]
    fn a_prompt_is_told_of_once_a_second_look_finds_it() {
        let pace = Duration::from_secs(8);
        let mut looks = Looks::default();
        assert_eq!(looks.wait(pace), pace);
        looks.take(Asking::Remote);
        assert_eq!(looks.told, Asking::No);
        assert_eq!(looks.wait(pace), SETTLES, "looked for again soon");
        looks.take(Asking::Remote);
        assert_eq!(looks.told, Asking::Remote);
        assert_eq!(looks.wait(pace), pace);
        looks.take(Asking::No);
        assert_eq!(looks.told, Asking::No, "gone is told at once");
    }

    #[test]
    fn a_prompt_gone_by_the_second_look_is_never_told_of() {
        let mut looks = Looks::default();
        let told = [Asking::Remote, Asking::No, Asking::Remote, Asking::No].map(|found| {
            looks.take(found);
            looks.told
        });
        assert_eq!(told, [Asking::No; 4]);
    }

    /// What is heard, and how long after the start, while a dialog for the password is up from
    /// `up.start` to `up.end` and a program says at `starts` that it waits for it.
    async fn heard_while(up: std::ops::Range<Duration>, starts: Option<Duration>) -> Vec<(Duration, Asking, bool)> {
        let (begun, soon) = (Instant::now(), Arc::new(Notify::new()));
        let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
        if let Some(starts) = starts {
            let soon = soon.clone();
            tokio::spawn(async move {
                sleep_until(begun + starts).await;
                soon.notify_one();
            });
        }
        let look = move || {
            if up.contains(&begun.elapsed()) {
                (Asking::Remote, Some(PasswordAsk { window: 7, says: String::new() }))
            } else {
                (Asking::No, None)
            }
        };
        let hears = {
            let heard = heard.clone();
            move |asking, password: Option<PasswordAsk>| {
                heard.lock().unwrap().push((begun.elapsed(), asking, password.is_some()));
                begun.elapsed() < Duration::from_secs(20)
            }
        };
        keep_looking(look, || true, soon, || Some(Duration::from_secs(8)), hears).await;
        std::mem::take(&mut *heard.lock().unwrap())
    }

    #[tokio::test(start_paused = true)]
    async fn a_dialog_a_program_waits_for_is_found_as_it_shows() {
        let secs = Duration::from_secs_f32;
        let heard = heard_while(secs(1.8)..secs(60.0), Some(secs(1.0))).await;
        let found = heard.iter().find(|(.., password)| *password).expect("found").0;
        assert!(found < secs(2.4), "found {found:?} after the start");
        let told = heard.iter().find(|(_, asking, _)| asking.is_asking()).expect("told").0;
        assert!(told >= secs(8.0), "a prompt calls the person only once it stays: {told:?}");

        let heard = heard_while(secs(1.8)..secs(60.0), None).await;
        assert!(heard.iter().all(|(at, ..)| *at >= secs(8.0)), "nobody waits, so nothing is hurried");
    }

    #[tokio::test(start_paused = true)]
    async fn prompts_are_looked_for_from_when_the_screen_first_shows() {
        let begun = Instant::now();
        let shows = move || begun.elapsed() >= Duration::from_secs(60);
        let look = move || {
            assert!(shows(), "there is no screen to look at yet");
            (Asking::Remote, None)
        };
        let told = Arc::new(std::sync::Mutex::new(None));
        let hears = {
            let told = told.clone();
            move |asking: Asking, _| {
                if asking.is_asking() {
                    *told.lock().unwrap() = Some(begun.elapsed());
                }
                !asking.is_asking()
            }
        };
        let looks = keep_looking(look, shows, Arc::new(Notify::new()), || Some(Duration::from_secs(8)), hears);
        tokio::time::timeout(Duration::from_secs(120), looks).await.expect("it looks again and again");
        let told = told.lock().unwrap().expect("the prompt is told of");
        assert!(told >= Duration::from_secs(60) && told < Duration::from_secs(90), "{told:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_dialog_that_closes_right_after_it_shows_calls_nobody() {
        let secs = Duration::from_secs_f32;
        let heard = heard_while(secs(1.2)..secs(3.0), Some(secs(1.0))).await;
        assert!(heard.iter().any(|(.., password)| *password), "a device in use hears of it");
        assert!(heard.iter().all(|(_, asking, _)| !asking.is_asking()));
    }

    #[test]
    fn a_view_is_kept_on_its_display() {
        let asked = Area { x: -10.0, y: 900.0, width: 100.0, height: 200.0 };
        assert_eq!(inside(asked, 1512.0, 982.0), Some(Area { x: 0.0, y: 900.0, width: 90.0, height: 82.0 }));
        assert_eq!(inside(Area { x: 2000.0, y: 0.0, width: 10.0, height: 10.0 }, 1512.0, 982.0), None);
    }

    #[test]
    fn frame_hash_changes_on_single_pixel_diff() {
        let view = Area { x: 0.0, y: 0.0, width: 4.0, height: 4.0 };
        let a = vec![0x42u8; 64];
        let mut b = a.clone();
        assert_eq!(hash_frame(&a, 0, view, 4, 4), hash_frame(&b, 0, view, 4, 4));
        b[37] ^= 1;
        assert_ne!(hash_frame(&a, 0, view, 4, 4), hash_frame(&b, 0, view, 4, 4));
    }

    #[tokio::test]
    async fn screen_inputs_execute_in_strict_fifo_order() {
        use std::sync::{Arc, Mutex};

        let log = Arc::new(Mutex::new(Vec::<&'static str>::new()));
        let recorded = log.clone();
        let queue = InputQueue::start(
            move |step: (&'static str, Duration)| {
                recorded.lock().unwrap().push(step.0);
                if !step.1.is_zero() {
                    std::thread::sleep(step.1);
                }
                recorded.lock().unwrap().push(match step.0 {
                    "type:start" => "type:end",
                    _ => "return:end",
                });
                Ok(())
            },
            |_, _| false,
        );

        let first = queue.enqueue(("type:start", Duration::from_millis(60)));
        let second = queue.enqueue(("return:start", Duration::ZERO));
        first.await.unwrap().unwrap();
        second.await.unwrap().unwrap();

        assert_eq!(*log.lock().unwrap(), vec!["type:start", "type:end", "return:start", "return:end"]);
    }

    #[tokio::test]
    async fn queued_drag_moves_coalesce_without_reordering_release() {
        use std::sync::{Arc, Mutex};

        let executed = Arc::new(Mutex::new(Vec::<(&'static str, i32)>::new()));
        let recorded = executed.clone();
        let queue = InputQueue::start(
            move |step: (&'static str, i32)| {
                if step.0 == "down" {
                    std::thread::sleep(Duration::from_millis(50));
                }
                recorded.lock().unwrap().push(step);
                Ok(())
            },
            |prev, next| prev.0 == "drag" && next.0 == "drag",
        );

        let r0 = queue.enqueue(("down", 0));
        let r1 = queue.enqueue(("drag", 1));
        let r2 = queue.enqueue(("drag", 2));
        let r3 = queue.enqueue(("drag", 3));
        let r4 = queue.enqueue(("up", 4));
        for rx in [r0, r1, r2, r3, r4] {
            rx.await.unwrap().unwrap();
        }
        assert_eq!(*executed.lock().unwrap(), vec![("down", 0), ("drag", 3), ("up", 4)]);
    }
}
