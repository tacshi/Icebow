//! Work under way that a person can still ask otherwise, or call off, up to where there is no way back.

use std::future::Future;

use anyhow::{Result, bail};
use tokio::sync::watch;

/// How far the work is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::host) enum Stands {
    /// It waits to begin, and can be asked otherwise.
    Waits,
    Began,
    Off,
    /// It can no longer be called off.
    Settled,
}

/// Work under way, as it was `asked`.
pub(in crate::host) struct Going<T>(watch::Sender<(T, Stands)>);

impl<T: Clone> Going<T> {
    pub(in crate::host) fn new(asked: T) -> Self {
        Self(watch::Sender::new((asked, Stands::Waits)))
    }

    pub(in crate::host) fn asked(&self) -> T {
        self.0.borrow().0.clone()
    }

    pub(in crate::host) fn is_off(&self) -> bool {
        self.0.borrow().1 == Stands::Off
    }

    /// Asks something else of work that still waits; says whether it did.
    pub(in crate::host) fn ask(&self, asked: T) -> bool {
        self.0.send_if_modified(|(kept, stands)| {
            let waits = *stands == Stands::Waits;
            if waits {
                *kept = asked;
            }
            waits
        })
    }

    /// Goes on to `next`, and says whether it stands there: what is off or settled stays that.
    pub(in crate::host) fn becomes(&self, next: Stands) -> bool {
        self.0.send_if_modified(|(_, stands)| {
            if matches!(stands, Stands::Waits | Stands::Began) {
                *stands = next;
            }
            *stands == next
        })
    }

    /// Does `work`, dropped as soon as all of this is called off.
    pub(in crate::host) async fn unless_off<R>(&self, work: impl Future<Output = Result<R>>) -> Result<R> {
        let mut heard = self.0.subscribe();
        tokio::select! {
            done = work => done,
            _ = heard.wait_for(|(_, stands)| *stands == Stands::Off) => bail!("It was called off."),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use super::*;

    #[test]
    fn it_can_be_asked_otherwise_until_it_begins() {
        let going = Going::new("ROCKYPC");
        assert!(going.ask("BWG"));
        assert!(going.becomes(Stands::Began));
        assert!(!going.ask("ROCKYPC"), "it is on its way");
        assert_eq!(going.asked(), "BWG");
    }

    #[tokio::test]
    async fn it_is_called_off_at_once_unless_it_is_settled() {
        let going = Arc::new(Going::new(()));
        let work = {
            let going = going.clone();
            tokio::spawn(async move { going.unless_off(std::future::pending::<Result<()>>()).await })
        };
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(going.becomes(Stands::Off));
        assert!(work.await.unwrap().is_err());
        assert!(going.becomes(Stands::Off), "asked twice, it is off all the same");
        assert!(!going.becomes(Stands::Settled), "it was called off first");

        let settled = Going::new(());
        assert!(settled.becomes(Stands::Settled));
        assert!(!settled.becomes(Stands::Off));
        assert!(!settled.is_off());
    }
}
