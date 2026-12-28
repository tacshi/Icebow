//! The clock that times from a computer are read against.

use std::time::Duration;

use nsh_core::{platform::Lifecycle, prelude::*, time::unix_ms};

/// The clock of the computer a view shows, as this device can tell it: what happened there carries
/// that computer's time, and the two clocks may differ. Provided over a view for the timers in it,
/// which go by this device's own clock without one.
#[derive(Clone, Copy)]
pub struct HostClock {
    ahead_ms: Option<Signal<f64>>,
}

impl HostClock {
    /// A clock that is `ahead_ms` ahead of this device's.
    pub fn new(ahead_ms: Signal<f64>) -> Self {
        Self { ahead_ms: Some(ahead_ms) }
    }

    pub fn provided() -> Self {
        use_context::<Self>().unwrap_or(Self { ahead_ms: None })
    }

    pub fn now_ms(self) -> f64 {
        unix_ms() + self.ahead_ms.map_or(0.0, |ahead| ahead.get_untracked())
    }

    /// How far this clock is ahead of `other`.
    pub fn ahead_of(self, other: Self) -> f64 {
        let ahead = |clock: Self| clock.ahead_ms.map_or(0.0, |ahead| ahead.get());
        ahead(self) - ahead(other)
    }

    /// The time there, told again each `tick` while `ticks` holds and the app is not in the background.
    pub fn every(self, tick: Duration, ticks: impl Fn() -> bool + 'static) -> Signal<f64> {
        let now = signal(self.now_ms());
        let going = computed(move || ticks() && lifecycle() != Lifecycle::Background);
        effect(move || {
            if let Some(ahead) = self.ahead_ms {
                ahead.get();
            }
            if !going.get() {
                return;
            }
            let _ = now.try_set(self.now_ms());
            spawn(async move {
                loop {
                    timer(tick).await;
                    if !now.try_set(self.now_ms()) {
                        break;
                    }
                }
            });
        });
        now
    }
}

#[cfg(test)]
mod tests {
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::*;

    #[test]
    fn a_timer_goes_by_the_clock_provided_and_follows_it_when_it_is_corrected() -> Result<(), String> {
        #[component]
        fn Bench() -> impl IntoElement {
            let ahead = signal(-600_000.0);
            let began_ms = unix_ms() - 600_000.0;
            provide_context(HostClock::new(ahead));
            let now = HostClock::provided().every(Duration::from_millis(50), || true);
            let ran = move || ((now.get() - began_ms) / 60_000.0) as i64;
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .child(nsh_base::button().on_press(move || ahead.set(0.0)).child(text("Correct")))
                    .child(text(move || format!("ran {}m", ran())))
            })
        }

        let mut app = Headless::start(EngineConfig::new(Root::of::<Bench>())).map_err(|e| e.to_string())?;
        app.wait_for("text:ran 0m")?;
        app.press("text:Correct")?;
        app.wait_for("text:ran 10m")?;
        Ok(())
    }
}
