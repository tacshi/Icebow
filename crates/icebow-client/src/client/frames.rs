//! Whole frames out of the bytes a host sends, with those it sent in parts put together again.

use std::io::Read;

use icebow_proto::{Frame, MAX_JOINED_FRAME, Reader};

/// Why a connection ends over what the host sent, in words that the app knows in each language.
pub(super) const TOO_LONG: &str = "The host sent more than this app can take at once.";
pub(super) const UNREADABLE: &str = "The host sent something this app cannot read.";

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
                if response.len().saturating_add(text.len()) > MAX_JOINED_FRAME {
                    return Err(TOO_LONG.into());
                }
                response.push_str(&text);
                if last {
                    return match serde_json::from_str(&std::mem::take(response)) {
                        Ok(frame @ Frame::Res { .. }) => Ok(Some(frame)),
                        _ => Err(UNREADABLE.into()),
                    };
                }
            }
            _ if !response.is_empty() => return Err(UNREADABLE.into()),
            Some(Frame::EventPart { text, last }) => {
                if event.len().saturating_add(text.len()) > MAX_JOINED_FRAME {
                    return Err(TOO_LONG.into());
                }
                event.push_str(&text);
                if last {
                    return serde_json::from_str(&std::mem::take(event)).map(Some).map_err(|_| UNREADABLE.into());
                }
            }
            _ if !event.is_empty() => return Err(UNREADABLE.into()),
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
    fn take_bytes_joins_parts_ignores_unknown_valid_json_and_rejects_malformed_json() {
        let mut parts = Parts::default();
        assert_eq!(parts.take_bytes(br#"{"unknown_future_frame":true}"#).unwrap(), None);
        assert!(parts.take_bytes(b"not-json").is_err());

        // Any frame can come in parts, not only an event.
        let bye = Frame::Bye { reason: "Update this app.".into() };
        let whole = serde_json::to_string(&bye).unwrap();
        let (first, rest) = whole.split_at(9);
        let part = |text: &str, last| serde_json::to_vec(&Frame::EventPart { text: text.into(), last }).unwrap();
        assert_eq!(parts.take_bytes(&part(first, false)).unwrap(), None);
        assert_eq!(parts.take_bytes(&part(rest, true)).unwrap(), Some(bye));

        // Unknown frame arriving mid-paged response still surfaces an interruption error.
        let part = serde_json::to_vec(&Frame::ResponsePart { text: "{".into(), last: false }).unwrap();
        assert_eq!(parts.take_bytes(&part).unwrap(), None);
        assert!(parts.take_bytes(br#"{"unknown_future_frame":true}"#).is_err());
    }
}
