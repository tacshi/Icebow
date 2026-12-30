use std::borrow::Cow;

use serde::de::DeserializeOwned;
use serde_json::Value;

pub const MAX_FRAME: usize = 1024 * 1024;
/// How long a frame may be that comes in parts, each of them at most `MAX_FRAME`.
pub const MAX_JOINED_FRAME: usize = 64 * 1024 * 1024;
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

/// Frames `message`, compressed when `compress` is true and it pays.
pub fn try_encode_wire(message: &Value, compress: bool) -> Result<Vec<u8>, FrameError> {
    let body = message.to_string().into_bytes();
    encode_wire_bytes(&body, compress)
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

    /// Returns the raw (decompressed if needed) JSON bytes of the next framed message without
    /// allocating an intermediate [`serde_json::Value`].
    pub fn next_raw_frame(&mut self) -> Result<Option<Cow<'_, [u8]>>, FrameError> {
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
        if compressed {
            let plain = miniz_oxide::inflate::decompress_to_vec_with_limit(&self.pending[start..end], MAX_FRAME)
                .map_err(|_| FrameError::NotJson)?;
            if self.cursor == self.pending.len() {
                self.reset();
            }
            Ok(Some(Cow::Owned(plain)))
        } else {
            Ok(Some(Cow::Borrowed(&self.pending[start..end])))
        }
    }

    /// Reads and deserializes the next framed JSON message directly into `T`, avoiding an
    /// intermediate [`serde_json::Value`] allocation.
    pub fn next_frame_typed<T: DeserializeOwned>(&mut self) -> Result<Option<T>, FrameError> {
        let Some(bytes) = self.next_raw_frame()? else {
            return Ok(None);
        };
        let parsed = serde_json::from_slice(&bytes).map(Some).map_err(|_| FrameError::NotJson);
        if self.cursor == self.pending.len() {
            self.reset();
        }
        parsed
    }

    pub fn next_frame(&mut self) -> Result<Option<Value>, FrameError> {
        self.next_frame_typed()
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
        let wire = [try_encode_wire(&first, false).unwrap(), try_encode_wire(&second, false).unwrap()].concat();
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

    #[test]
    fn next_frame_typed_decodes_compressed_and_plain_directly() {
        #[derive(Debug, PartialEq, serde::Deserialize)]
        struct Msg {
            kind: String,
            payload: String,
        }
        let plain_val = json!({ "kind": "small", "payload": "ok" });
        let big_val = json!({ "kind": "big", "payload": "a".repeat(2048) });
        let wire = [try_encode_wire(&plain_val, true).unwrap(), try_encode_wire(&big_val, true).unwrap()].concat();
        let mut reader = Reader::default();
        reader.feed(&wire);
        assert_eq!(reader.next_frame_typed::<Msg>().unwrap(), Some(Msg { kind: "small".into(), payload: "ok".into() }));
        assert_eq!(
            reader.next_frame_typed::<Msg>().unwrap(),
            Some(Msg { kind: "big".into(), payload: "a".repeat(2048) })
        );
        assert_eq!(reader.next_frame_typed::<Msg>().unwrap(), None);
    }
}
