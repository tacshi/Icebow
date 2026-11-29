//! Bonjour where the system gives a program none of its own to use (Linux, where Avahi may or
//! may not be there): mDNS spoken by this process, on every interface the machine has onto a
//! network.

use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};

/// The service's kind as mDNS writes it, in the network's own domain.
fn kind() -> String {
    format!("{}.local.", super::SERVICE)
}

/// A host's record on its network, for as long as this is kept: the daemon that answers for
/// it, and what it is known by.
pub(super) struct Announced {
    daemon: ServiceDaemon,
    name: String,
}

impl Drop for Announced {
    fn drop(&mut self) {
        // Said gone, so that a device looking now does not try a code that ended.
        if let Ok(said) = self.daemon.unregister(&self.name) {
            let _ = said.recv_timeout(Duration::from_millis(500));
        }
        let _ = self.daemon.shutdown();
    }
}

pub(super) fn announce(name: &str, port: u16, said: &[(&str, String)]) -> Option<Announced> {
    let daemon = ServiceDaemon::new().ok()?;
    let said: Vec<(&str, &str)> = said.iter().map(|(key, value)| (*key, value.as_str())).collect();
    let record = ServiceInfo::new(&kind(), name, &format!("{name}.local."), (), port, &said[..]).ok()?;
    let record = record.enable_addr_auto();
    let name = record.get_fullname().to_owned();
    daemon.register(record).ok()?;
    Some(Announced { daemon, name })
}

/// Nobody's leave is asked to look here.
pub(super) fn look(
    least: Duration,
    longest: Duration,
    quiet: Duration,
) -> Result<Vec<Vec<(String, String)>>, super::NotAllowed> {
    Ok(heard(least, longest, quiet))
}

fn heard(least: Duration, longest: Duration, quiet: Duration) -> Vec<Vec<(String, String)>> {
    let Ok(daemon) = ServiceDaemon::new() else { return Vec::new() };
    let Ok(heard) = daemon.browse(&kind()) else { return Vec::new() };
    let (started, deadline) = (Instant::now(), Instant::now() + longest);
    let (mut found, mut last) = (Vec::new(), None::<Instant>);
    loop {
        let until = last.map_or(deadline, |last| (last + quiet).max(started + least).min(deadline));
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        match heard.recv_timeout(left) {
            Ok(ServiceEvent::ServiceResolved(service)) => {
                let said = ["id", "at"].into_iter().filter_map(|key| {
                    service.get_property_val_str(key).map(|value| (key.to_owned(), value.to_owned()))
                });
                found.push(said.collect());
                last = Some(Instant::now());
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let _ = daemon.shutdown();
    found
}
