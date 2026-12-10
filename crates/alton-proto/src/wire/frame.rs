use serde_json::Value;

pub const MAX_FRAME: usize = 1024 * 1024;
/// High bit of the 4-byte big-endian length header: when set, the frame body is raw-deflate
/// compressed JSON whose uncompressed length is at most `MAX_FRAME`.
pub const COMPRESSED_FLAG: u32 = 0x8000_0000;
const COMPRESS_MIN_BYTES: usize = 512;

#[derive(Debug, PartialEq, Eq)]
pub enum FrameError {
    TooLong(usize),
    NotJson,
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrameError::TooLong(length) => write!(out, "a frame of {length} bytes is longer than allowed"),
            FrameError::NotJson => write!(out, "a frame was not JSON"),
        }
    }
}

impl std::error::Error for FrameError {}

fn frame_bytes(len: u32, body: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(4 + body.len());
    frame.extend_from_slice(&len.to_be_bytes());
    frame.extend_from_slice(body);
    frame
}

/// Frames an already-serialized UTF-8 JSON payload, optionally applying raw-deflate compression
/// when `compress` is true and the payload is large enough to benefit.
pub fn encode_wire_bytes(body: &[u8], compress: bool) -> Result<Vec<u8>, FrameError> {
    if body.len() > MAX_FRAME {
        return Err(FrameError::TooLong(body.len()));
    }
    if compress && body.len() >= COMPRESS_MIN_BYTES {
        let deflated = miniz_oxide::deflate::compress_to_vec(body, 4);
        if deflated.len() < body.len()
            && let Ok(len) = u32::try_from(deflated.len())
        {
            return Ok(frame_bytes(len | COMPRESSED_FLAG, &deflated));
        }
    }
    let len = u32::try_from(body.len()).map_err(|_| FrameError::TooLong(body.len()))?;
    Ok(frame_bytes(len, body))
}

pub fn try_encode(message: &Value) -> Result<Vec<u8>, FrameError> {
    try_encode_wire(message, false)
}

pub fn try_encode_wire(message: &Value, compress: bool) -> Result<Vec<u8>, FrameError> {
    let body = message.to_string().into_bytes();
    encode_wire_bytes(&body, compress)
}

pub fn encode(message: &Value) -> Vec<u8> {
    let body = message.to_string().into_bytes();
    debug_assert!(
        body.len() <= MAX_FRAME,
        "encoded frame ({} bytes) exceeds MAX_FRAME ({MAX_FRAME} bytes); use try_encode for variable-size payloads",
        body.len()
    );
    let len = u32::try_from(body.len()).unwrap_or(u32::MAX);
    frame_bytes(len, &body)
}

#[derive(Default)]
pub struct Reader {
    pending: Vec<u8>,
    cursor: usize,
}

impl Reader {
    fn reset(&mut self) {
        self.pending.clear();
        self.cursor = 0;
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        if self.cursor == self.pending.len() {
            self.reset();
        } else if self.cursor >= 64 * 1024 && self.cursor * 2 >= self.pending.len() {
            self.pending.drain(..self.cursor);
            self.cursor = 0;
        }
        self.pending.extend_from_slice(bytes);
    }

    pub fn next_frame(&mut self) -> Result<Option<Value>, FrameError> {
        let unread = &self.pending[self.cursor..];
        let Some(head) = unread.first_chunk::<4>() else {
            return Ok(None);
        };
        let raw = u32::from_be_bytes(*head);
        let compressed = (raw & COMPRESSED_FLAG) != 0;
        let length = (raw & !COMPRESSED_FLAG) as usize;
        if length > MAX_FRAME {
            self.reset();
            return Err(FrameError::TooLong(length));
        }
        if unread.len() < 4 + length {
            return Ok(None);
        }
        let start = self.cursor + 4;
        let end = start + length;
        self.cursor = end;
        let slice = &self.pending[start..end];
        let parsed = if compressed {
            match miniz_oxide::inflate::decompress_to_vec_with_limit(slice, MAX_FRAME) {
                Ok(plain) => serde_json::from_slice(&plain).map(Some).map_err(|_| FrameError::NotJson),
                Err(_) => Err(FrameError::NotJson),
            }
        } else {
            serde_json::from_slice(slice).map(Some).map_err(|_| FrameError::NotJson)
        };
        if self.cursor == self.pending.len() {
            self.reset();
        }
        parsed
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn frames_survive_arriving_a_byte_at_a_time() {
        let first = json!({ "method": "sessions.send", "params": { "text": "héllo" } });
        let second = json!({ "id": 2 });
        let wire = [encode(&first), encode(&second)].concat();
        let mut reader = Reader::default();
        let mut seen = Vec::new();
        for byte in wire {
            reader.feed(&[byte]);
            while let Some(frame) = reader.next_frame().unwrap() {
                seen.push(frame);
            }
        }
        assert_eq!(seen, [first, second]);
    }

    #[test]
    fn compressed_large_frames_shrink_and_round_trip() {
        let large = json!({
            "frame": "event",
            "sessions": (0..64).map(|i| json!({
                "id": format!("w{i}"),
                "title": "A repetitive session summary payload",
                "says": "Working through the same structured JSON keys over and over again",
            })).collect::<Vec<_>>(),
        });
        let plain = try_encode_wire(&large, false).unwrap();
        let packed = try_encode_wire(&large, true).unwrap();
        assert!(packed.len() * 3 < plain.len(), "expected strong compression: {} vs {}", packed.len(), plain.len());
        let header = u32::from_be_bytes(packed[..4].try_into().unwrap());
        assert_ne!(header & COMPRESSED_FLAG, 0);

        let mut reader = Reader::default();
        reader.feed(&packed);
        assert_eq!(reader.next_frame().unwrap(), Some(large));
    }

    #[test]
    fn small_frames_stay_uncompressed_even_when_compression_enabled() {
        let small = json!({ "id": 1 });
        let wire = try_encode_wire(&small, true).unwrap();
        let header = u32::from_be_bytes(wire[..4].try_into().unwrap());
        assert_eq!(header & COMPRESSED_FLAG, 0);
        let mut reader = Reader::default();
        reader.feed(&wire);
        assert_eq!(reader.next_frame().unwrap(), Some(small));
    }

    #[test]
    fn a_frame_longer_than_allowed_is_refused_before_it_is_read() {
        let mut reader = Reader::default();
        reader.feed(&((MAX_FRAME + 1) as u32).to_be_bytes());
        assert_eq!(reader.next_frame(), Err(FrameError::TooLong(MAX_FRAME + 1)));
    }

    #[test]
    fn compressed_frame_inflating_past_limit_is_rejected() {
        let huge = vec![b' '; MAX_FRAME + 1024];
        let deflated = miniz_oxide::deflate::compress_to_vec(&huge, 4);
        assert!(deflated.len() < MAX_FRAME);
        let mut wire = Vec::with_capacity(4 + deflated.len());
        wire.extend_from_slice(&((deflated.len() as u32) | COMPRESSED_FLAG).to_be_bytes());
        wire.extend_from_slice(&deflated);
        let mut reader = Reader::default();
        reader.feed(&wire);
        assert_eq!(reader.next_frame(), Err(FrameError::NotJson));
    }

    #[test]
    fn a_frame_that_is_not_json_is_an_error() {
        let mut reader = Reader::default();
        reader.feed(&[0, 0, 0, 3, b'n', b'o', b'!']);
        assert_eq!(reader.next_frame(), Err(FrameError::NotJson));
    }
}
