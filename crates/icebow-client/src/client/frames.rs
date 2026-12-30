//! Whole frames out of the bytes a host sends, with those it sent in parts put together again.

use std::io::Read;

use icebow_proto::{Frame, Reader};

const MAX_EVENT: usize = 64 * 1024 * 1024;

/// The parts of a frame that a host sent in several, until its last one comes.
#[derive(Default)]
pub(super) struct Parts {
    response: String,
    event: String,
}

impl Parts {
    /// Parses raw UTF-8 JSON bytes directly into a [`Frame`] in a single pass, falling back to
    /// syntax validation only when a frame variant is unrecognized (preserving forward
    /// compatibility with newer hosts while rejecting malformed non-JSON payloads).
    pub(super) fn take_bytes(&mut self, bytes: &[u8]) -> Result<Option<Frame>, String> {
        match serde_json::from_slice::<Frame>(bytes) {
            Ok(frame) => self.take_result(Some(frame)),
            Err(_) => {
                serde_json::from_slice::<serde::de::IgnoredAny>(bytes)
                    .map_err(|_| icebow_proto::FrameError::NotJson.to_string())?;
                self.take_result(None)
            }
        }
    }

    /// Parses a UTF-8 JSON text frame directly into a [`Frame`] without building an intermediate
    /// `serde_json::Value`, ignoring malformed non-JSON messages while still surfacing paged frame
    /// errors.
    #[cfg(target_arch = "wasm32")]
    pub(super) fn take_text(&mut self, text: &str) -> Result<Option<Frame>, String> {
        match serde_json::from_str::<Frame>(text) {
            Ok(frame) => self.take_result(Some(frame)),
            Err(_) => {
                if serde_json::from_str::<serde::de::IgnoredAny>(text).is_ok() {
                    self.take_result(None)
                } else {
                    Ok(None)
                }
            }
        }
    }

    fn take_result(&mut self, frame: Option<Frame>) -> Result<Option<Frame>, String> {
        let Self { response, event } = self;
        match frame {
            Some(Frame::ResponsePart { text, last }) if event.is_empty() => {
                if response.len().saturating_add(text.len()) > MAX_EVENT {
                    return Err("A paged response from the host is too large.".into());
                }
                response.push_str(&text);
                if last {
                    return match serde_json::from_str(&std::mem::take(response)) {
                        Ok(frame @ Frame::Res { .. }) => Ok(Some(frame)),
                        _ => Err("Invalid paged response from the host.".into()),
                    };
                }
            }
            _ if !response.is_empty() => return Err("The host interrupted a paged response.".into()),
            Some(Frame::EventPart { text, last }) => {
                if event.len().saturating_add(text.len()) > MAX_EVENT {
                    return Err("A paged event from the host is too large.".into());
                }
                event.push_str(&text);
                if last {
                    let event = serde_json::from_str(&std::mem::take(event)).map_err(|e| e.to_string())?;
                    return Ok(Some(Frame::Event(event)));
                }
            }
            _ if !event.is_empty() => return Err("The host interrupted a paged event.".into()),
            Some(frame) => return Ok(Some(frame)),
            None => {}
        }
        Ok(None)
    }
}

pub(crate) fn next(stream: &mut dyn Read, reader: &mut Reader) -> Result<Frame, String> {
    let mut parts = Parts::default();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        if let Some(raw) = reader.next_raw_frame().map_err(|e| e.to_string())? {
            if let Some(frame) = parts.take_bytes(&raw)? {
                return Ok(frame);
            }
            continue;
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return Err("The connection to the host was lost.".into()),
            Ok(n) => reader.feed(&chunk[..n]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_bytes_ignores_unknown_valid_json_and_rejects_malformed_json() {
        let mut parts = Parts::default();
        assert_eq!(parts.take_bytes(br#"{"unknown_future_frame":true}"#).unwrap(), None);
        assert!(parts.take_bytes(b"not-json").is_err());

        // Unknown frame arriving mid-paged response still surfaces an interruption error.
        let part = serde_json::to_vec(&Frame::ResponsePart { text: "{".into(), last: false }).unwrap();
        assert_eq!(parts.take_bytes(&part).unwrap(), None);
        assert!(parts.take_bytes(br#"{"unknown_future_frame":true}"#).is_err());
    }
}
