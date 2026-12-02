//! An answer given from a notice's button, carried to its host on a connection of its own. Pressing
//! "Allow once" may have just woken Gannet, or started it with no screen made, long after its own
//! link to the host went quiet: the answer is tried again while the host cannot be reached, and on
//! iOS the system keeps Gannet awake meanwhile.

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use gannet_client::Delivered;
use gannet_proto::Call;

/// How long an answer is tried, within the half minute iOS keeps an app awake for it.
const TRYING: Duration = Duration::from_secs(25);

/// Gives `call` to the host kept in the folder `home` finds, which it may not know at once, and calls
/// `unreached` if it could not reach the host in time.
pub(super) fn give(
    home: impl Fn() -> Option<PathBuf> + Send + 'static,
    call: Call,
    unreached: impl FnOnce() + Send + 'static,
) {
    let awake = Awake::begin();
    std::thread::spawn(move || {
        let _awake = awake;
        let (started, mut pause) = (Instant::now(), Duration::from_millis(500));
        loop {
            let delivered = match home() {
                Some(home) => gannet_client::deliver(&host(home), call.clone()),
                None => Delivered::Unreached("Where Gannet keeps that computer is not known yet.".to_owned()),
            };
            match delivered {
                Delivered::Taken(_) => break,
                Delivered::Refused(why) => {
                    log::warn!("notices: the host did not take an answer: {why}");
                    break;
                }
                Delivered::Unreached(_) if started.elapsed() + pause < TRYING => {
                    std::thread::sleep(pause);
                    pause *= 2;
                }
                Delivered::Unreached(why) => {
                    log::warn!("notices: an answer did not reach its host: {why}");
                    unreached();
                    break;
                }
            }
        }
    });
}

fn host(home: PathBuf) -> gannet_client::Host {
    if gannet_link::paired(&home) {
        gannet_client::Host::Linked { home, code: None, name: String::new() }
    } else {
        gannet_client::Host::Here(home)
    }
}

#[cfg(target_os = "ios")]
use self::ios::Awake;

/// Elsewhere Gannet goes on running while an answer is carried.
#[cfg(not(target_os = "ios"))]
struct Awake;

#[cfg(not(target_os = "ios"))]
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

    /// Gannet kept running by iOS until this goes, or the time the system allows runs out.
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
