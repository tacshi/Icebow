//! Stateful IMA/DVI ADPCM decoder for Android TV Voice over BLE (ATVV) microphone streams
//! (16 kHz mono, 4-bit high-nibble-first packing).

const INDEX_TABLE: [i8; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];

const STEP_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66, 73, 80, 88, 97, 107,
    118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658, 724, 796, 876, 963,
    1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894,
    6484, 7132, 7845, 8630, 9493, 10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794,
    32767,
];

/// Stateful IMA/DVI ADPCM decoder matching the ATVV BLE voice specification.
#[derive(Debug, Clone, Default)]
pub(crate) struct ImaAdpcmDecoder {
    predictor: i32,
    step_index: usize,
}

impl ImaAdpcmDecoder {
    pub(crate) const fn new() -> Self {
        Self { predictor: 0, step_index: 0 }
    }

    pub(crate) fn reset(&mut self) {
        self.predictor = 0;
        self.step_index = 0;
    }

    /// Resynchronizes predictor and step index from an ATVV `AUDIO_SYNC` (`0x0A`) packet.
    pub(crate) fn sync(&mut self, predictor: i16, step_index: u8) {
        self.predictor = i32::from(predictor);
        self.step_index = usize::from(step_index).min(STEP_TABLE.len() - 1);
    }

    /// Decodes a single 4-bit IMA ADPCM nibble into a signed 16-bit PCM sample.
    #[inline]
    pub(crate) fn decode_nibble(&mut self, nibble: u8) -> i16 {
        let code = nibble & 0x0F;
        let step = STEP_TABLE[self.step_index];
        let mut diff = step >> 3;
        if (code & 0x01) != 0 {
            diff += step >> 2;
        }
        if (code & 0x02) != 0 {
            diff += step >> 1;
        }
        if (code & 0x04) != 0 {
            diff += step;
        }
        if (code & 0x08) != 0 {
            self.predictor -= diff;
        } else {
            self.predictor += diff;
        }
        self.predictor = self.predictor.clamp(i32::from(i16::MIN), i32::from(i16::MAX));
        let next_index = (self.step_index as i32) + i32::from(INDEX_TABLE[usize::from(code)]);
        self.step_index = next_index.clamp(0, (STEP_TABLE.len() - 1) as i32) as usize;
        self.predictor as i16
    }

    /// Decodes packed ATVV ADPCM bytes (high nibble first, then low nibble) into normalized
    /// `-1.0..=1.0` float PCM samples suitable for `AVAudioPCMBuffer` / `SFSpeechRecognizer`.
    pub(crate) fn decode_atvv_bytes(&mut self, bytes: &[u8], out: &mut Vec<f32>) {
        out.reserve(bytes.len() * 2);
        for &byte in bytes {
            let hi = self.decode_nibble((byte >> 4) & 0x0F);
            let lo = self.decode_nibble(byte & 0x0F);
            out.push(f32::from(hi) / 32768.0);
            out.push(f32::from(lo) / 32768.0);
        }
    }
}

/// Parses an ATVV `AUDIO_SYNC` (`0x0A`) control notification and returns `(predictor, step_index)`.
///
/// Supports both 6-byte ATVV v0.4/v1.0 sync frames (`[0x0A, seq_hi, seq_lo, pred_hi, pred_lo, idx]`)
/// and compact 4-byte sync frames (`[0x0A, pred_hi, pred_lo, idx]`).
pub(crate) fn parse_audio_sync(payload: &[u8]) -> Option<(i16, u8)> {
    if payload.first().copied() != Some(0x0A) {
        return None;
    }
    match payload.len() {
        len if len >= 6 => {
            let predictor = i16::from_be_bytes([payload[3], payload[4]]);
            let step_index = payload[5];
            Some((predictor, step_index))
        }
        4 => {
            let predictor = i16::from_be_bytes([payload[1], payload[2]]);
            let step_index = payload[3];
            Some((predictor, step_index))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_high_nibble_first_and_stays_in_unit_range() {
        let mut dec = ImaAdpcmDecoder::new();
        let mut pcm = Vec::new();
        // High nibble 0x7 (+max delta), low nibble 0xF (-max delta).
        dec.decode_atvv_bytes(&[0x7F, 0x3A, 0x00, 0x88], &mut pcm);
        assert_eq!(pcm.len(), 8);
        assert!(pcm[0] > 0.0, "positive high nibble should move sample positive");
        assert!(pcm[1] < pcm[0], "negative low nibble should pull sample down");
        for &s in &pcm {
            assert!((-1.0..=1.0).contains(&s), "sample out of range: {s}");
        }
    }

    #[test]
    fn sync_restores_predictor_and_clamps_step_index() {
        let mut dec = ImaAdpcmDecoder::new();
        let (pred, idx) = parse_audio_sync(&[0x0A, 0x00, 0x05, 0x04, 0x00, 120]).unwrap();
        assert_eq!(pred, 1024);
        assert_eq!(idx, 120);
        dec.sync(pred, idx);
        let sample = dec.decode_nibble(0x00);
        assert!(sample > 1024);
    }

    #[test]
    fn reset_clears_state_deterministically() {
        let mut a = ImaAdpcmDecoder::new();
        let mut b = ImaAdpcmDecoder::new();
        let mut out_a = Vec::new();
        let mut out_b = Vec::new();
        a.decode_atvv_bytes(&[0x5A, 0x3C], &mut out_a);
        a.reset();
        out_a.clear();
        a.decode_atvv_bytes(&[0x12, 0x34], &mut out_a);
        b.decode_atvv_bytes(&[0x12, 0x34], &mut out_b);
        assert_eq!(out_a, out_b);
    }
}
