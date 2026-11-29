//! Frames on the control stream: a 4-byte length, big-endian, then one JSON object.

use serde_json::Value;

/// The largest frame a peer accepts. A longer one ends the connection.
pub const MAX_FRAME: usize = 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum FrameError {
    /// The peer announced a frame longer than [`MAX_FRAME`].
    TooLong(usize),
    /// The frame was not JSON.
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

/// One frame, ready to write.
pub fn encode(message: &Value) -> Vec<u8> {
    let body = message.to_string().into_bytes();
    let mut frame = Vec::with_capacity(4 + body.len());
    frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
    frame.extend_from_slice(&body);
    frame
}

/// Turns bytes, as they arrive in pieces of any size, back into frames.
#[derive(Default)]
pub struct Reader {
    pending: Vec<u8>,
}

impl Reader {
    /// Takes the bytes that just arrived.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.pending.extend_from_slice(bytes);
    }

    /// The next whole frame, if one has arrived.
    pub fn next_frame(&mut self) -> Result<Option<Value>, FrameError> {
        let Some(head) = self.pending.first_chunk::<4>() else {
            return Ok(None);
        };
        let length = u32::from_be_bytes(*head) as usize;
        if length > MAX_FRAME {
            return Err(FrameError::TooLong(length));
        }
        if self.pending.len() < 4 + length {
            return Ok(None);
        }
        let frame: Vec<u8> = self.pending.drain(..4 + length).skip(4).collect();
        serde_json::from_slice(&frame).map(Some).map_err(|_| FrameError::NotJson)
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
    fn a_frame_longer_than_allowed_is_refused_before_it_is_read() {
        let mut reader = Reader::default();
        reader.feed(&((MAX_FRAME + 1) as u32).to_be_bytes());
        assert_eq!(reader.next_frame(), Err(FrameError::TooLong(MAX_FRAME + 1)));
    }

    #[test]
    fn a_frame_that_is_not_json_is_an_error() {
        let mut reader = Reader::default();
        reader.feed(&[0, 0, 0, 3, b'n', b'o', b'!']);
        assert_eq!(reader.next_frame(), Err(FrameError::NotJson));
    }
}
