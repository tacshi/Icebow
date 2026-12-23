//! An answer given from a notice's button, carried to its host on a connection of its own. Pressing
//! "Allow once" may have just woken Icebow, or started it with no screen made, long after its own
//! link to the host went quiet: the answer is tried again while the host cannot be reached, and on
//! iOS the system keeps Icebow awake meanwhile.

use crate::i18n::tr_string;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use icebow_client::Delivered;
use icebow_proto::Call;

/// How long an answer is tried, within the half minute iOS keeps an app awake for it.
#[cfg(any(target_os = "macos", target_os = "ios"))]
const TRYING: Duration = Duration::from_secs(25);

/// Synchronously delivers `call` to the host kept in the folder `home` finds, retrying for up to
/// `budget`. Calls `unreached` and returns `false` if the host could not be reached in time.
pub(super) fn deliver_blocking(
    home: impl Fn() -> Option<PathBuf>,
    call: Call,
    budget: Duration,
    unreached: impl FnOnce(),
) -> bool {
    let (started, mut pause) = (Instant::now(), Duration::from_millis(500));
    loop {
        let delivered = match home() {
            Some(home) => icebow_client::deliver(&host(home), call.clone()),
            None => Delivered::Unreached(tr_string("app.notices_answer.where_icebow_keeps_that_computer_is_not")),
        };
        match delivered {
            Delivered::Taken(_) => return true,
            Delivered::Refused(why) => {
                log::warn!("notices: the host did not take an answer: {why}");
                return true;
            }
            Delivered::Unreached(_) if started.elapsed() + pause < budget => {
                std::thread::sleep(pause);
                pause *= 2;
            }
            Delivered::Unreached(why) => {
                log::warn!("notices: an answer did not reach its host: {why}");
                unreached();
                return false;
            }
        }
    }
}

/// Gives `call` to the host kept in the folder `home` finds, which it may not know at once, and calls
/// `unreached` if it could not reach the host in time.
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(super) fn give(
    home: impl Fn() -> Option<PathBuf> + Send + 'static,
    call: Call,
    unreached: impl FnOnce() + Send + 'static,
) {
    let awake = Awake::begin();
    std::thread::spawn(move || {
        let _awake = awake;
        let _ = deliver_blocking(home, call, TRYING, unreached);
    });
}

fn host(home: PathBuf) -> icebow_client::Host {
    if icebow_link::paired(&home) {
        icebow_client::Host::Linked { home, code: None, name: String::new() }
    } else {
        icebow_client::Host::Here(home)
    }
}

#[cfg(target_os = "ios")]
use self::ios::Awake;

/// Elsewhere Icebow goes on running while an answer is carried.
#[cfg(target_os = "macos")]
struct Awake;

#[cfg(target_os = "macos")]
impl Awake {
    fn begin() -> Self {
        Awake
    }
}

#[cfg(target_os = "ios")]
mod ios {
    use std::sync::{Arc, Mutex, PoisonError};

    use block2::RcBlock;
    use dispatch2::DispatchQueue;
    use objc2::MainThreadMarker;
    use objc2_ui_kit::{UIApplication, UIBackgroundTaskIdentifier};

    /// Icebow kept running by iOS until this goes, or the time the system allows runs out.
    pub(super) struct Awake(Arc<Mutex<Option<UIBackgroundTaskIdentifier>>>);

    impl Awake {
        pub(super) fn begin() -> Self {
            let task = Arc::new(Mutex::new(None));
            if let Some(main) = MainThreadMarker::new() {
                let expired = task.clone();
                let ends = RcBlock::new(move || end(&expired));
                let begun =
                    UIApplication::sharedApplication(main).beginBackgroundTaskWithExpirationHandler(Some(&ends));
                *task.lock().unwrap_or_else(PoisonError::into_inner) = Some(begun);
            }
            Awake(task)
        }
    }

    impl Drop for Awake {
        fn drop(&mut self) {
            end(&self.0);
        }
    }

    fn end(task: &Mutex<Option<UIBackgroundTaskIdentifier>>) {
        let Some(begun) = task.lock().unwrap_or_else(PoisonError::into_inner).take() else { return };
        DispatchQueue::main().exec_async(move || {
            if let Some(main) = MainThreadMarker::new() {
                UIApplication::sharedApplication(main).endBackgroundTask(begun);
            }
        });
    }
}
