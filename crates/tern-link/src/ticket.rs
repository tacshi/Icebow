//! What a person gives a device to pair it with a host: the eight digits the host shows, for a
//! device on its own network, or the long code it gives for a computer somewhere else.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use tern_proto::HostId;

use crate::code::{Code, LINK};

/// The long code: everything a computer on another network needs to reach a host once and ask
/// to be paired. It is text to copy and paste, and a link that opens Tern.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    pub host: HostId,
    /// How to reach the host: its addresses, and then its relay.
    pub reach: Vec<String>,
    /// A 128-bit secret, in hex, that works once and expires in five minutes.
    pub secret: String,
}

impl Ticket {
    /// The long code as text.
    pub fn to_text(&self) -> String {
        let json = serde_json::to_vec(self).expect("a ticket is plain data");
        format!("{LINK}{}", URL_SAFE_NO_PAD.encode(json))
    }
}

/// What a person gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Given {
    /// The digits a host on this device's network shows, typed or read from its QR code.
    Near(Code),
    /// A long code, from a host anywhere.
    Far(Ticket),
}

/// Why what was given is not something to pair with.
#[derive(Debug, PartialEq, Eq)]
pub enum NotACode {
    /// The text is not a pairing code at all.
    Other,
    /// It is a long code, from a version this build cannot read.
    Unreadable,
}

/// Said as a person reads it.
impl std::fmt::Display for NotACode {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NotACode::Other => write!(out, "That is not a pairing code. A code is 8 digits."),
            NotACode::Unreadable => {
                write!(out, "That pairing code is from a version of Tern this one cannot read. Update the older one.")
            }
        }
    }
}

impl std::error::Error for NotACode {}

impl Given {
    /// Reads what a camera saw, or a person typed or pasted. A phone's keyboard capitalises the
    /// first letter and a message breaks a long line: neither makes it another code.
    pub fn parse(text: &str) -> Result<Given, NotACode> {
        if let Some(code) = Code::parse(text) {
            return Ok(Given::Near(code));
        }
        let text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        let marked = text.get(..LINK.len()).is_some_and(|start| start.eq_ignore_ascii_case(LINK));
        let body = text.get(LINK.len()..).filter(|_| marked).ok_or(NotACode::Other)?;
        let json = URL_SAFE_NO_PAD.decode(body).map_err(|_| NotACode::Unreadable)?;
        serde_json::from_slice(&json).map(Given::Far).map_err(|_| NotACode::Unreadable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket() -> Ticket {
        Ticket {
            host: HostId("b5ee3c2a".into()),
            reach: vec!["192.168.1.20:4433".into(), "relay.example".into()],
            secret: "00112233445566778899aabbccddeeff".into(),
        }
    }

    #[test]
    fn a_long_code_reads_back_as_it_was_written() {
        let text = ticket().to_text();
        assert!(text.starts_with("tern1:"));
        assert_eq!(Given::parse(&format!("  {text}\n")), Ok(Given::Far(ticket())));
        // As a phone's keyboard and a message leave it: a capital first, and a line break.
        let (first, rest) = text.split_at(30);
        assert_eq!(Given::parse(&format!("T{}\n {rest}", &first[1..])), Ok(Given::Far(ticket())));
    }

    #[test]
    fn digits_are_a_code_for_a_host_nearby() {
        let Ok(Given::Near(code)) = Given::parse("1234 5678") else { panic!("not read as digits") };
        assert_eq!(code.digits(), "12345678");
        assert_eq!(Given::parse(&code.link()), Ok(Given::Near(code)));
    }

    #[test]
    fn other_text_is_not_a_code() {
        assert_eq!(Given::parse("https://example.com"), Err(NotACode::Other));
        assert_eq!(Given::parse("1234 567"), Err(NotACode::Other));
        assert_eq!(Given::parse("tern1:!!!"), Err(NotACode::Unreadable));
        assert_eq!(Given::parse("tern1:e30"), Err(NotACode::Unreadable));
    }
}
