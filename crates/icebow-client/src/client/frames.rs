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
    /// Takes in what a host sent, and gives the frame it completes.
    pub(super) fn take(&mut self, value: serde_json::Value) -> Result<Option<Frame>, String> {
        let Self { response, event } = self;
        match serde_json::from_value(value) {
            Ok(Frame::ResponsePart { text, last }) if event.is_empty() => {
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
            Ok(Frame::EventPart { text, last }) => {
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
            Ok(frame) => return Ok(Some(frame)),
            Err(_) => {}
        }
        Ok(None)
    }
}

pub(crate) fn next(stream: &mut dyn Read, reader: &mut Reader) -> Result<Frame, String> {
    let mut parts = Parts::default();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(value) = reader.next_frame().map_err(|e| e.to_string())? {
            if let Some(frame) = parts.take(value)? {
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
