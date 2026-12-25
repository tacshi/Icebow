//! Whole frames out of the bytes a host sends, with those it sent in parts put together again.

use std::io::Read;

use icebow_proto::{Frame, Reader};

const MAX_EVENT: usize = 64 * 1024 * 1024;

pub(crate) fn next(stream: &mut dyn Read, reader: &mut Reader) -> Result<Frame, String> {
    let mut response = String::new();
    let mut event = String::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(value) = reader.next_frame().map_err(|e| e.to_string())? {
            match serde_json::from_value(value) {
                Ok(Frame::ResponsePart { text, last }) if event.is_empty() => {
                    if response.len().saturating_add(text.len()) > MAX_EVENT {
                        return Err("A paged response from the host is too large.".into());
                    }
                    response.push_str(&text);
                    if last {
                        return match serde_json::from_str(&response) {
                            Ok(frame @ Frame::Res { .. }) => Ok(frame),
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
                        return serde_json::from_str(&event).map(Frame::Event).map_err(|e| e.to_string());
                    }
                }
                _ if !event.is_empty() => return Err("The host interrupted a paged event.".into()),
                Ok(frame) => return Ok(frame),
                Err(_) => {}
            }
            continue;
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return Err("The connection to the host was lost.".into()),
            Ok(n) => reader.feed(&chunk[..n]),
        }
    }
}
