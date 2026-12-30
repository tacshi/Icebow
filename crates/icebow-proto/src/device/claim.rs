use super::Simulator;

const UUID_LEN: usize = 36;
const EMULATOR_PREFIX: &str = "emulator-";

/// A simulator or emulator device identifier recognized inside a resource claim string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimedDevice<'a> {
    /// Apple CoreSimulator UDID (8-4-4-4-12 UUID), e.g. `73933C58-B955-4A60-8B13-33B846943398`.
    SimulatorUdid(&'a str),
    /// Android emulator adb serial, e.g. `emulator-5554`.
    AndroidEmulator(&'a str),
}

impl<'a> ClaimedDevice<'a> {
    /// The raw device identifier string (UDID or emulator serial).
    pub fn id(self) -> &'a str {
        match self {
            Self::SimulatorUdid(udid) => udid,
            Self::AndroidEmulator(serial) => serial,
        }
    }

    /// Returns `simulator`'s user-friendly name when this identifier refers to it.
    pub fn simulator_name(self, simulator: &Simulator) -> Option<&str> {
        let id = simulator.id.0.as_str();
        let matched = match self {
            Self::SimulatorUdid(udid) => id.strip_prefix("ios:").unwrap_or(id).eq_ignore_ascii_case(udid),
            Self::AndroidEmulator(serial) => id.strip_prefix("android:").unwrap_or(id).eq_ignore_ascii_case(serial),
        };
        matched.then_some(simulator.name.as_str()).map(str::trim).filter(|name| !name.is_empty())
    }

    fn eq_ignore_ascii_case(self, other: Self) -> bool {
        match (self, other) {
            (Self::SimulatorUdid(a), Self::SimulatorUdid(b)) | (Self::AndroidEmulator(a), Self::AndroidEmulator(b)) => {
                a.eq_ignore_ascii_case(b)
            }
            _ => false,
        }
    }
}

/// Extracts all distinct simulator UDIDs and Android emulator serials referenced in `what`,
/// preserving their first-seen order.
pub fn claimed_devices(what: &str) -> Vec<ClaimedDevice<'_>> {
    let bytes = what.as_bytes();
    let mut found: Vec<ClaimedDevice<'_>> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if i > 0 && !is_id_boundary(bytes[i - 1]) {
            i += 1;
            continue;
        }
        if let Some((device, end)) = match_uuid_at(what, bytes, i).or_else(|| match_emulator_at(what, bytes, i)) {
            if !found.iter().any(|seen| seen.eq_ignore_ascii_case(device)) {
                found.push(device);
            }
            i = end;
            continue;
        }
        i += 1;
    }
    found
}

/// Formats a user-friendly display label for a claim `what` by showing only its resolved device
/// names joined by commas. Unresolved IDs in a multi-device claim fall back to their raw ID; if
/// `what` has no recognized device IDs or none resolve, returns `None`.
pub fn format_device_claim<'a>(
    what: &'a str,
    mut resolve: impl FnMut(ClaimedDevice<'a>) -> Option<String>,
) -> Option<String> {
    let devices = claimed_devices(what);
    if devices.is_empty() {
        return None;
    }
    let mut resolved_any = false;
    let mut parts = Vec::with_capacity(devices.len());
    for device in devices {
        if let Some(name) = resolve(device).map(|name| name.trim().to_owned()).filter(|name| !name.is_empty()) {
            resolved_any = true;
            parts.push(name);
        } else {
            parts.push(device.id().to_owned());
        }
    }
    if !resolved_any {
        return None;
    }
    let formatted = parts.join(", ");
    (formatted != what.trim()).then_some(formatted)
}

/// Resolves a claim `what` against a list of known `simulators` into a user-friendly display label.
pub fn format_claim_with_simulators(what: &str, simulators: &[Simulator]) -> Option<String> {
    format_device_claim(what, |device| {
        simulators.iter().find_map(|simulator| device.simulator_name(simulator)).map(str::to_owned)
    })
}

fn match_uuid_at<'a>(what: &'a str, bytes: &[u8], start: usize) -> Option<(ClaimedDevice<'a>, usize)> {
    let end = start.checked_add(UUID_LEN)?;
    if end > bytes.len() || !is_uuid(&bytes[start..end]) {
        return None;
    }
    if end < bytes.len() && !is_id_boundary(bytes[end]) {
        return None;
    }
    Some((ClaimedDevice::SimulatorUdid(&what[start..end]), end))
}

fn match_emulator_at<'a>(what: &'a str, bytes: &[u8], start: usize) -> Option<(ClaimedDevice<'a>, usize)> {
    let digits_start = start.checked_add(EMULATOR_PREFIX.len())?;
    if digits_start >= bytes.len() || !bytes[start..digits_start].eq_ignore_ascii_case(EMULATOR_PREFIX.as_bytes()) {
        return None;
    }
    let mut end = digits_start;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    if end == digits_start || (end < bytes.len() && !is_id_boundary(bytes[end])) {
        return None;
    }
    Some((ClaimedDevice::AndroidEmulator(&what[start..end]), end))
}

fn is_id_boundary(byte: u8) -> bool {
    !(byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn is_uuid(bytes: &[u8]) -> bool {
    if bytes.len() != UUID_LEN {
        return false;
    }
    bytes.iter().enumerate().all(|(idx, &byte)| match idx {
        8 | 13 | 18 | 23 => byte == b'-',
        _ => byte.is_ascii_hexdigit(),
    })
}

#[cfg(test)]
mod tests {
    use super::super::{SimulatorId, System};

    use super::*;

    const IPAD_UDID: &str = "73933C58-B955-4A60-8B13-33B846943398";
    const IPAD_NAME: &str = "iPad Pro 11-inch (M5)";
    const IPHONE_UDID: &str = "66ECF9AE-BBEB-4672-9F9C-5D3B187C2504";
    const IPHONE_NAME: &str = "iPhone 17 Pro";

    fn ipad_sim() -> Simulator {
        Simulator { id: SimulatorId(format!("ios:{IPAD_UDID}")), name: IPAD_NAME.into(), system: System::Ios }
    }

    fn iphone_sim() -> Simulator {
        Simulator { id: SimulatorId(format!("ios:{IPHONE_UDID}")), name: IPHONE_NAME.into(), system: System::Ios }
    }

    fn pixel_sim() -> Simulator {
        Simulator {
            id: SimulatorId("android:emulator-5554".into()),
            name: "Pixel 8 API 35".into(),
            system: System::Android,
        }
    }

    #[test]
    fn recognizes_single_and_multiple_device_ids_and_deduplicates_them() {
        assert_eq!(claimed_devices(&format!("simulator {IPAD_UDID}")), vec![ClaimedDevice::SimulatorUdid(IPAD_UDID)]);
        let lower = IPAD_UDID.to_ascii_lowercase();
        assert_eq!(claimed_devices(&format!("simulator ios:{lower}")), vec![ClaimedDevice::SimulatorUdid(&lower)]);
        assert_eq!(
            claimed_devices(&format!("simulators {IPHONE_UDID} and {IPAD_UDID}")),
            vec![ClaimedDevice::SimulatorUdid(IPHONE_UDID), ClaimedDevice::SimulatorUdid(IPAD_UDID)]
        );
        assert_eq!(
            claimed_devices(&format!("{IPAD_UDID} and {}", IPAD_UDID.to_ascii_lowercase())),
            vec![ClaimedDevice::SimulatorUdid(IPAD_UDID)]
        );
        assert_eq!(claimed_devices("simulator emulator-5554"), vec![ClaimedDevice::AndroidEmulator("emulator-5554")]);
        assert_eq!(claimed_devices("android:emulator-5556"), vec![ClaimedDevice::AndroidEmulator("emulator-5556")]);
        assert!(claimed_devices("the screen").is_empty());
        assert!(claimed_devices("iOS simulator").is_empty());
        assert!(claimed_devices("pushing main in Icebow").is_empty());
        assert!(claimed_devices("my-emulator-5554").is_empty());
        assert!(claimed_devices("emulator-abc").is_empty());
        assert!(claimed_devices(&format!("{IPAD_UDID}-extra")).is_empty());
    }

    #[test]
    fn formats_any_claim_phrasing_with_device_ids_to_clean_device_names() {
        let sims = vec![iphone_sim(), ipad_sim(), pixel_sim()];
        for raw in [
            format!("simulator {IPHONE_UDID}"),
            format!("simulator {}", IPHONE_UDID.to_ascii_lowercase()),
            format!("iOS simulator {IPHONE_UDID}"),
            format!("iPhone simulator {IPHONE_UDID}"),
            format!("iPhone 17 Pro simulator (udid: {IPHONE_UDID})"),
            format!("iPhone 17 Pro (iOS 27.3, {IPHONE_UDID})"),
            format!("simulator ios:{IPHONE_UDID}"),
            format!("ios:{IPHONE_UDID}"),
            IPHONE_UDID.to_owned(),
            format!("screenshots on {IPHONE_UDID}"),
            format!("在 {IPHONE_UDID} 上测试"),
        ] {
            assert_eq!(format_claim_with_simulators(&raw, &sims).as_deref(), Some(IPHONE_NAME), "raw={raw:?}");
        }

        for raw in [
            "simulator emulator-5554",
            "android emulator emulator-5554",
            "emulator emulator-5554",
            "android:emulator-5554",
            "simulator android:emulator-5554",
            "emulator-5554",
            "Android Emulator (emulator-5554)",
        ] {
            assert_eq!(format_claim_with_simulators(raw, &sims).as_deref(), Some("Pixel 8 API 35"), "raw={raw:?}");
        }

        assert_eq!(
            format_claim_with_simulators(&format!("simulators {IPHONE_UDID} and {IPAD_UDID}"), &sims).as_deref(),
            Some("iPhone 17 Pro, iPad Pro 11-inch (M5)")
        );
        assert_eq!(
            format_claim_with_simulators(&format!("devices {IPHONE_UDID}, emulator-5554"), &sims).as_deref(),
            Some("iPhone 17 Pro, Pixel 8 API 35")
        );
        assert_eq!(
            format_claim_with_simulators(
                &format!("simulators {IPHONE_UDID} and 00000000-0000-0000-0000-000000000000"),
                &sims
            )
            .as_deref(),
            Some("iPhone 17 Pro, 00000000-0000-0000-0000-000000000000")
        );
        assert_eq!(format_claim_with_simulators("simulator 00000000-0000-0000-0000-000000000000", &sims), None);
        assert_eq!(format_claim_with_simulators("the screen", &sims), None);
    }
}
