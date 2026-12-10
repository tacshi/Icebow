use serde_json::Value;

pub const MAX_FRAME: usize = 1024 * 1024;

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

pub fn try_encode(message: &Value) -> Result<Vec<u8>, FrameError> {
    let body = message.to_string().into_bytes();
    if body.len() > MAX_FRAME {
        return Err(FrameError::TooLong(body.len()));
    }
    let len = u32::try_from(body.len()).map_err(|_| FrameError::TooLong(body.len()))?;
    Ok(frame_bytes(len, &body))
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
        let length = u32::from_be_bytes(*head) as usize;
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
        let parsed = serde_json::from_slice(&self.pending[start..end]).map(Some).map_err(|_| FrameError::NotJson);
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
