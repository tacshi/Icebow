use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};

fn kind() -> String {
    format!("{}.local.", super::SERVICE)
}

pub(super) struct Announced {
    daemon: ServiceDaemon,
    name: String,
}

impl Drop for Announced {
    fn drop(&mut self) {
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

pub(super) fn look(least: Duration, longest: Duration, quiet: Duration) -> Result<Vec<super::Said>, super::NotAllowed> {
    Ok(heard(least, longest, quiet))
}

fn heard(least: Duration, longest: Duration, quiet: Duration) -> Vec<super::Said> {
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
                let said = ["id", "at", "pair"].into_iter().filter_map(|key| {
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
