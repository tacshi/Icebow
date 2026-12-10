use std::{
    sync::{OnceLock, mpsc},
    time::Duration,
};

use alton_proto::{Area, Key, Picture};
use anyhow::{Result, anyhow};
use tokio::sync::oneshot;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as system;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as system;

const PROMPTS: Duration = Duration::from_secs(2);

/// Whether this computer's system is asking to allow something, and whether it keeps the prompt
/// for a person at the computer (as Windows does for UAC and elevated prompts).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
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

    pub(crate) fn as_u8(self) -> u8 {
        match self {
            Self::No => 0,
            Self::Remote => 1,
            Self::AtComputer => 2,
        }
    }

    pub(crate) fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Remote,
            2 => Self::AtComputer,
            _ => Self::No,
        }
    }
}

/// Whether this host can show its computer's screen to a device elsewhere, and act on it.
pub(crate) fn shown() -> bool {
    system::shown()
}

pub(crate) enum Act {
    Look { display: usize, view: Option<Area>, width: u32 },
}

pub(crate) enum Input {
    Click { display: usize, x: f64, y: f64 },
    Type(String),
    Press(Key),
}

struct InputQueue<T> {
    send: mpsc::Sender<(T, oneshot::Sender<Result<()>>)>,
}

impl<T: Send + 'static> InputQueue<T> {
    fn start(mut run: impl FnMut(T) -> Result<()> + Send + 'static) -> Self {
        let (send, recv) = mpsc::channel::<(T, oneshot::Sender<Result<()>>)>();
        std::thread::Builder::new()
            .name("alton-screen-input".into())
            .spawn(move || {
                while let Ok((item, reply)) = recv.recv() {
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

/// Enqueues a screen input action (`Click`, `Type`, `Press`) synchronously so actions sent back to
/// back (such as typing a lock-screen password followed by Return) execute in strict FIFO order
/// without interleaving keystrokes.
pub(crate) fn enqueue_input(input: Input) -> oneshot::Receiver<Result<()>> {
    static QUEUE: OnceLock<InputQueue<Input>> = OnceLock::new();
    QUEUE
        .get_or_init(|| {
            InputQueue::start(|input| match input {
                Input::Click { display, x, y } => system::click(display, x, y),
                Input::Type(text) => system::type_text(&text),
                Input::Press(key) => system::press(key),
            })
        })
        .enqueue(input)
}

pub(crate) async fn act(act: Act) -> Result<Option<Picture>> {
    tokio::task::spawn_blocking(move || match act {
        Act::Look { display, view, width } => system::look(display, view, width).map(Some),
    })
    .await?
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

pub(crate) fn watch(heard: impl Fn(Asking) -> bool + Send + 'static) {
    if !cfg!(any(target_os = "macos", windows)) || !shown() {
        return;
    }
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(PROMPTS).await;
            let asking = tokio::task::spawn_blocking(system::asking).await.unwrap_or(Asking::No);
            if !heard(asking) {
                return;
            }
        }
    });
}

#[cfg(not(any(target_os = "macos", windows)))]
mod system {
    use alton_proto::{Area, Key, Picture};
    use anyhow::{Result, bail};

    use super::Asking;

    const NOT_YET: &str = "Alton shows the screen of a Mac or a Windows PC, and not yet this computer\u{2019}s.";

    pub(super) fn shown() -> bool {
        false
    }

    pub(super) fn look(_: usize, _: Option<Area>, _: u32) -> Result<Picture> {
        bail!(NOT_YET)
    }

    pub(super) fn click(_: usize, _: f64, _: f64) -> Result<()> {
        bail!(NOT_YET)
    }

    pub(super) fn type_text(_: &str) -> Result<()> {
        bail!(NOT_YET)
    }

    pub(super) fn press(_: Key) -> Result<()> {
        bail!(NOT_YET)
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
    fn a_view_is_kept_on_its_display() {
        let asked = Area { x: -10.0, y: 900.0, width: 100.0, height: 200.0 };
        assert_eq!(inside(asked, 1512.0, 982.0), Some(Area { x: 0.0, y: 900.0, width: 90.0, height: 82.0 }));
        assert_eq!(inside(Area { x: 2000.0, y: 0.0, width: 10.0, height: 10.0 }, 1512.0, 982.0), None);
    }

    #[tokio::test]
    async fn screen_inputs_execute_in_strict_fifo_order() {
        use std::sync::{Arc, Mutex};

        let log = Arc::new(Mutex::new(Vec::<&'static str>::new()));
        let recorded = log.clone();
        let queue = InputQueue::start(move |step: (&'static str, Duration)| {
            recorded.lock().unwrap().push(step.0);
            if !step.1.is_zero() {
                std::thread::sleep(step.1);
            }
            recorded.lock().unwrap().push(match step.0 {
                "type:start" => "type:end",
                _ => "return:end",
            });
            Ok(())
        });

        let first = queue.enqueue(("type:start", Duration::from_millis(60)));
        let second = queue.enqueue(("return:start", Duration::ZERO));
        first.await.unwrap().unwrap();
        second.await.unwrap().unwrap();

        assert_eq!(*log.lock().unwrap(), vec!["type:start", "type:end", "return:start", "return:end"]);
    }
}
