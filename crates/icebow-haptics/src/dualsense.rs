//! DualSense USB & Bluetooth HID output report encoding for adaptive triggers and rumble motors.
//!
//! Ported from BridgeSense's `RawDualSenseTouchpadReader` and `DualSenseAdaptiveTriggerEffect`
//! so Icebow plugins can control DualSense haptics and adaptive triggers reliably even from a
//! background or headless host daemon.

use icebow_proto::{HapticTriggerMode, HapticTriggerRequest, HapticTriggerSide};

pub const SONY_VENDOR_ID: u16 = 0x054c;
pub const DUALSENSE_PRODUCT_IDS: [u16; 2] = [0x0ce6, 0x0df2];

pub const OUTPUT_REPORT_ID_USB: u8 = 0x02;
pub const OUTPUT_REPORT_ID_BLUETOOTH: u8 = 0x31;
pub const OUTPUT_REPORT_SIZE_USB: usize = 48;
pub const OUTPUT_REPORT_SIZE_BLUETOOTH: usize = 78;
const OUTPUT_REPORT_TAG_BLUETOOTH: u8 = 0x10;
const OUTPUT_REPORT_CRC_SEED: u8 = 0xa2;

const TRIGGER_MODE_OFF: u8 = 0x05;
const TRIGGER_MODE_FEEDBACK: u8 = 0x21;
const TRIGGER_MODE_WEAPON: u8 = 0x25;
const TRIGGER_MODE_VIBRATION: u8 = 0x26;

/// DualSense progressive trigger curve parameters (modeled after BridgeSense's Drive profiles).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrivingTriggerProfile {
    pub start_position: f32,
    pub end_position: f32,
    pub start_strength: f32,
    pub end_strength: f32,
}

impl DrivingTriggerProfile {
    /// BridgeSense progressive brake resistance on L2.
    pub const BRAKE: Self = Self { start_position: 0.05, end_position: 1.0, start_strength: 0.20, end_strength: 0.90 };
    /// BridgeSense lighter accelerator resistance on R2.
    pub const THROTTLE: Self =
        Self { start_position: 0.05, end_position: 1.0, start_strength: 0.10, end_strength: 0.65 };

    pub fn new(start_position: f32, end_position: f32, start_strength: f32, end_strength: f32) -> Self {
        let sp = clamp01(start_position);
        let ep = clamp01(end_position).max(sp);
        Self {
            start_position: sp,
            end_position: ep,
            start_strength: clamp01(start_strength),
            end_strength: clamp01(end_strength),
        }
    }

    pub fn strength_at(self, position: f32) -> f32 {
        let pos = clamp01(position);
        if pos < self.start_position {
            return 0.0;
        }
        if self.end_position <= self.start_position {
            return self.end_strength;
        }
        let progress = ((pos - self.start_position) / (self.end_position - self.start_position)).clamp(0.0, 1.0);
        self.start_strength + (self.end_strength - self.start_strength) * progress
    }
}

/// Resolved 11-byte DualSense adaptive trigger effect payload.
pub type TriggerEffectBytes = [u8; 11];

/// Payload options for constructing a DualSense USB or Bluetooth HID output report.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OutputReportSpec {
    /// Compatible rumble motors `(left_low_freq, right_high_freq)`.
    pub rumble: Option<(u8, u8)>,
    /// Left (L2) adaptive trigger 11-byte effect.
    pub left_trigger: Option<TriggerEffectBytes>,
    /// Right (R2) adaptive trigger 11-byte effect.
    pub right_trigger: Option<TriggerEffectBytes>,
}

pub fn trigger_off_bytes() -> TriggerEffectBytes {
    let mut bytes = [0_u8; 11];
    bytes[0] = TRIGGER_MODE_OFF;
    bytes
}

pub fn trigger_feedback_bytes(start_position: f32, resistive_strength: f32) -> TriggerEffectBytes {
    let position = normalized_position(start_position);
    let strength = normalized_strength(resistive_strength);
    if strength == 0 {
        return trigger_off_bytes();
    }
    let mut out = [0_u8; 11];
    out[0] = TRIGGER_MODE_FEEDBACK;
    out[1..].copy_from_slice(&bitpacked_zones_from(position, strength, 0));
    out
}

pub fn trigger_progressive_feedback_bytes(profile: DrivingTriggerProfile) -> TriggerEffectBytes {
    let mut strengths = [0_u8; 10];
    let mut any = false;
    for (idx, slot) in strengths.iter_mut().enumerate() {
        let s = normalized_strength(profile.strength_at((idx as f32 + 0.5) / 10.0));
        if s > 0 {
            any = true;
        }
        *slot = s;
    }
    if !any {
        return trigger_off_bytes();
    }
    let mut out = [0_u8; 11];
    out[0] = TRIGGER_MODE_FEEDBACK;
    out[1..].copy_from_slice(&bitpacked_zones(&strengths, 0));
    out
}

pub fn trigger_weapon_bytes(start_position: f32, end_position: f32, resistive_strength: f32) -> TriggerEffectBytes {
    let start = normalized_position(start_position).clamp(2, 7);
    let end = normalized_position(end_position).clamp(start + 1, 8);
    let strength = normalized_strength(resistive_strength);
    if strength == 0 {
        return trigger_off_bytes();
    }
    let zones: u16 = (1_u16 << start) | (1_u16 << end);
    let mut out = [0_u8; 11];
    out[0] = TRIGGER_MODE_WEAPON;
    out[1] = (zones & 0xff) as u8;
    out[2] = ((zones >> 8) & 0xff) as u8;
    out[3] = strength - 1;
    out
}

pub fn trigger_vibration_bytes(start_position: f32, amplitude: f32, frequency: f32) -> TriggerEffectBytes {
    let position = normalized_position(start_position);
    let strength = normalized_strength(amplitude);
    let raw_freq = normalized_frequency(frequency);
    if strength == 0 || raw_freq == 0 {
        return trigger_off_bytes();
    }
    let mut out = [0_u8; 11];
    out[0] = TRIGGER_MODE_VIBRATION;
    out[1..].copy_from_slice(&bitpacked_zones_from(position, strength, raw_freq));
    out
}

/// Encodes an arbitrary 10-zone resistance curve (or 10-zone vibration curve when `frequency > 0`).
pub fn trigger_custom_zones_bytes(zone_strengths: &[f32], frequency: Option<f32>) -> TriggerEffectBytes {
    let mut strengths = [0_u8; 10];
    let mut any = false;
    for (slot, &val) in strengths.iter_mut().zip(zone_strengths.iter()) {
        let s = normalized_strength(val);
        if s > 0 {
            any = true;
        }
        *slot = s;
    }
    if !any {
        return trigger_off_bytes();
    }
    let raw_freq = frequency.map(normalized_frequency).unwrap_or(0);
    let mut out = [0_u8; 11];
    out[0] = if raw_freq > 0 { TRIGGER_MODE_VIBRATION } else { TRIGGER_MODE_FEEDBACK };
    out[1..].copy_from_slice(&bitpacked_zones(&strengths, raw_freq));
    out
}

/// Encodes a direct 1..=11 byte DualSense trigger firmware payload (zero-padded to 11 bytes).
pub fn trigger_raw_bytes(raw: &[u8]) -> TriggerEffectBytes {
    if raw.is_empty() {
        return trigger_off_bytes();
    }
    let mut out = [0_u8; 11];
    let len = raw.len().min(out.len());
    out[..len].copy_from_slice(&raw[..len]);
    out
}

/// Encodes a [`HapticTriggerRequest`] into left and/or right DualSense trigger payloads.
pub fn encode_trigger_request(req: &HapticTriggerRequest) -> (Option<TriggerEffectBytes>, Option<TriggerEffectBytes>) {
    let req = req.clone().sanitized();
    let for_side = |is_left: bool| -> TriggerEffectBytes {
        match req.mode {
            HapticTriggerMode::Off | HapticTriggerMode::Unknown => trigger_off_bytes(),
            HapticTriggerMode::Feedback => {
                let start = req.start_position.unwrap_or(0.12);
                let strength = req.strength.unwrap_or(0.35);
                trigger_feedback_bytes(start, strength)
            }
            HapticTriggerMode::Slope => {
                let default_profile =
                    if is_left { DrivingTriggerProfile::BRAKE } else { DrivingTriggerProfile::THROTTLE };
                let profile = DrivingTriggerProfile::new(
                    req.start_position.unwrap_or(default_profile.start_position),
                    req.end_position.unwrap_or(default_profile.end_position),
                    req.start_strength.unwrap_or(default_profile.start_strength),
                    req.end_strength.or(req.strength).unwrap_or(default_profile.end_strength),
                );
                trigger_progressive_feedback_bytes(profile)
            }
            HapticTriggerMode::Weapon => {
                let start = req.start_position.unwrap_or(0.18);
                let end = req.end_position.unwrap_or(0.78);
                let strength = req.strength.unwrap_or(0.95);
                trigger_weapon_bytes(start, end, strength)
            }
            HapticTriggerMode::Vibration => {
                let start = req.start_position.unwrap_or(0.12);
                let amplitude = req.strength.unwrap_or(0.45);
                let frequency = req.frequency.unwrap_or(0.5);
                trigger_vibration_bytes(start, amplitude, frequency)
            }
            HapticTriggerMode::Zones => trigger_custom_zones_bytes(&req.zone_strengths, req.frequency),
            HapticTriggerMode::Raw => trigger_raw_bytes(&req.raw_bytes),
        }
    };

    match req.side {
        HapticTriggerSide::Left => (Some(for_side(true)), None),
        HapticTriggerSide::Right => (None, Some(for_side(false))),
        HapticTriggerSide::Both => (Some(for_side(true)), Some(for_side(false))),
    }
}

/// Builds a complete DualSense USB (`0x02`, 48 bytes) or Bluetooth (`0x31`, 78 bytes with CRC-32)
/// HID output report.
pub fn build_output_report(spec: OutputReportSpec, is_bluetooth: bool, sequence: u8) -> Vec<u8> {
    let report_size = if is_bluetooth { OUTPUT_REPORT_SIZE_BLUETOOTH } else { OUTPUT_REPORT_SIZE_USB };
    let mut report = vec![0_u8; report_size];
    let common_offset = if is_bluetooth {
        report[0] = OUTPUT_REPORT_ID_BLUETOOTH;
        report[1] = (sequence & 0x0f) << 4;
        report[2] = OUTPUT_REPORT_TAG_BLUETOOTH;
        3
    } else {
        report[0] = OUTPUT_REPORT_ID_USB;
        1
    };

    let mut valid_flag0 = 0_u8;
    if let Some((left_motor, right_motor)) = spec.rumble {
        // Bit 0 enables compatible vibration, bit 1 enables haptics-select rumble mode.
        valid_flag0 |= 0x03;
        report[common_offset + 2] = right_motor;
        report[common_offset + 3] = left_motor;
    }
    if let Some(right_bytes) = spec.right_trigger {
        valid_flag0 |= 1 << 2;
        report[common_offset + 10..common_offset + 21].copy_from_slice(&right_bytes);
    }
    if let Some(left_bytes) = spec.left_trigger {
        valid_flag0 |= 1 << 3;
        report[common_offset + 21..common_offset + 32].copy_from_slice(&left_bytes);
    }
    report[common_offset] = valid_flag0;

    if is_bluetooth {
        let crc = crc32(OUTPUT_REPORT_CRC_SEED, &report[..report_size - 4]);
        report[report_size - 4] = (crc & 0xff) as u8;
        report[report_size - 3] = ((crc >> 8) & 0xff) as u8;
        report[report_size - 2] = ((crc >> 16) & 0xff) as u8;
        report[report_size - 1] = ((crc >> 24) & 0xff) as u8;
    }

    report
}

pub fn crc32(seed: u8, bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffff_u32;
    crc = crc32_step(crc, seed);
    for &byte in bytes {
        crc = crc32_step(crc, byte);
    }
    !crc
}

fn crc32_step(mut value: u32, byte: u8) -> u32 {
    value ^= u32::from(byte);
    for _ in 0..8 {
        if (value & 1) == 1 {
            value = (value >> 1) ^ 0xedb8_8320;
        } else {
            value >>= 1;
        }
    }
    value
}

fn bitpacked_zones_from(position: usize, strength: u8, frequency: u8) -> [u8; 10] {
    let mut strengths = [0_u8; 10];
    for slot in strengths.iter_mut().skip(position) {
        *slot = strength;
    }
    bitpacked_zones(&strengths, frequency)
}

fn bitpacked_zones(strengths: &[u8; 10], frequency: u8) -> [u8; 10] {
    let mut active_zones = 0_u16;
    let mut strength_zones = 0_u32;
    for (idx, &s) in strengths.iter().enumerate() {
        if s > 0 {
            let val = u32::from((s - 1) & 0x07);
            active_zones |= 1_u16 << idx;
            strength_zones |= val << (3 * idx);
        }
    }
    [
        (active_zones & 0xff) as u8,
        ((active_zones >> 8) & 0xff) as u8,
        (strength_zones & 0xff) as u8,
        ((strength_zones >> 8) & 0xff) as u8,
        ((strength_zones >> 16) & 0xff) as u8,
        ((strength_zones >> 24) & 0xff) as u8,
        0,
        0,
        frequency,
        0,
    ]
}

fn clamp01(v: f32) -> f32 {
    if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }
}

fn normalized_position(value: f32) -> usize {
    (clamp01(value) * 9.0).round().clamp(0.0, 9.0) as usize
}

fn normalized_strength(value: f32) -> u8 {
    (clamp01(value) * 8.0).round().clamp(0.0, 8.0) as u8
}

fn normalized_frequency(value: f32) -> u8 {
    (clamp01(value) * 255.0).round().clamp(0.0, 255.0) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_usb_and_bluetooth_adaptive_trigger_reports_with_valid_crc() {
        let req = HapticTriggerRequest {
            side: HapticTriggerSide::Both,
            mode: HapticTriggerMode::Slope,
            ..HapticTriggerRequest::default()
        };
        let (left, right) = encode_trigger_request(&req);
        assert_eq!(left.unwrap()[0], TRIGGER_MODE_FEEDBACK);
        assert_eq!(right.unwrap()[0], TRIGGER_MODE_FEEDBACK);
        // Brake (left) is stiffer than throttle (right).
        assert_ne!(left, right);

        let usb =
            build_output_report(OutputReportSpec { rumble: None, left_trigger: left, right_trigger: right }, false, 0);
        assert_eq!(usb.len(), OUTPUT_REPORT_SIZE_USB);
        assert_eq!(usb[0], OUTPUT_REPORT_ID_USB);
        assert_eq!(usb[1], 0x0c); // left + right trigger flags
        assert_eq!(&usb[11..22], &right.unwrap());
        assert_eq!(&usb[22..33], &left.unwrap());

        let bt = build_output_report(
            OutputReportSpec { rumble: Some((128, 64)), left_trigger: left, right_trigger: None },
            true,
            5,
        );
        assert_eq!(bt.len(), OUTPUT_REPORT_SIZE_BLUETOOTH);
        assert_eq!(bt[0], OUTPUT_REPORT_ID_BLUETOOTH);
        assert_eq!(bt[1], 5 << 4);
        assert_eq!(bt[2], OUTPUT_REPORT_TAG_BLUETOOTH);
        assert_eq!(bt[3], 0x03 | (1 << 3)); // rumble + left trigger
        assert_eq!(bt[5], 64); // right motor
        assert_eq!(bt[6], 128); // left motor
        let expected_crc = crc32(OUTPUT_REPORT_CRC_SEED, &bt[..74]);
        let actual_crc = u32::from_le_bytes([bt[74], bt[75], bt[76], bt[77]]);
        assert_eq!(actual_crc, expected_crc);
    }

    #[test]
    fn encodes_weapon_vibration_and_off_trigger_effects() {
        let weapon = trigger_weapon_bytes(0.18, 0.78, 0.95);
        assert_eq!(weapon[0], TRIGGER_MODE_WEAPON);
        assert_ne!(weapon[1] | weapon[2], 0);
        assert_eq!(weapon[3], 7); // strength 8 -> encoded as 7

        let vib = trigger_vibration_bytes(0.12, 0.45, 0.5);
        assert_eq!(vib[0], TRIGGER_MODE_VIBRATION);
        assert_eq!(vib[9], 128);

        let off = trigger_off_bytes();
        assert_eq!(off, [TRIGGER_MODE_OFF, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(trigger_feedback_bytes(0.2, 0.0), off);

        // Two-stage camera shutter curve across arbitrary 10 zones.
        let zones = trigger_custom_zones_bytes(&[0.0, 0.0, 0.25, 0.75, 0.25, 0.0, 0.0, 0.9, 1.0, 1.0], None);
        assert_eq!(zones[0], TRIGGER_MODE_FEEDBACK);
        let vib_zones = trigger_custom_zones_bytes(&[0.0, 0.5, 1.0], Some(0.4));
        assert_eq!(vib_zones[0], TRIGGER_MODE_VIBRATION);
        assert!(vib_zones[9] > 0);

        let raw = trigger_raw_bytes(&[0x23, 0x05, 0x02, 0x40]);
        assert_eq!(&raw[..4], &[0x23, 0x05, 0x02, 0x40]);
        assert_eq!(&raw[4..], &[0; 7]);
    }
}
