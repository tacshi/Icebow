//! What a host shows as a QR code when a person adds a device.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use mayfly_proto::HostId;
use serde::{Deserialize, Serialize};

/// Marks a ticket's text, and the layout of what follows.
const PREFIX: &str = "mayfly1:";

/// Everything a new device needs to reach a host once and ask to be paired.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    pub host: HostId,
    /// How to reach the host: relay and direct addresses, most direct first.
    pub reach: Vec<String>,
    /// A 128-bit secret, in hex, that works once and expires in five minutes.
    pub secret: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum TicketError {
    /// The text is not a Mayfly ticket at all.
    NotATicket,
    /// It is one, from a version this build cannot read.
    Unreadable,
}

impl std::fmt::Display for TicketError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TicketError::NotATicket => write!(out, "this is not a Mayfly pairing code"),
            TicketError::Unreadable => {
                write!(out, "this pairing code is from a version of Mayfly this one cannot read")
            }
        }
    }
}

impl std::error::Error for TicketError {}

impl Ticket {
    /// The ticket as text, for a QR code.
    pub fn to_text(&self) -> String {
        let json = serde_json::to_vec(self).expect("a ticket is plain data");
        format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(json))
    }

    /// Reads a ticket back from what a camera saw, or a person pasted or typed. A phone's
    /// keyboard capitalises the first letter and a message breaks a long line: neither makes
    /// it another code.
    pub fn parse(text: &str) -> Result<Ticket, TicketError> {
        let text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        let marked = text.get(..PREFIX.len()).is_some_and(|start| start.eq_ignore_ascii_case(PREFIX));
        let body = text.get(PREFIX.len()..).filter(|_| marked).ok_or(TicketError::NotATicket)?;
        let json = URL_SAFE_NO_PAD.decode(body).map_err(|_| TicketError::Unreadable)?;
        serde_json::from_slice(&json).map_err(|_| TicketError::Unreadable)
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
    fn a_ticket_reads_back_as_it_was_written() {
        let text = ticket().to_text();
        assert!(text.starts_with("mayfly1:"));
        assert_eq!(Ticket::parse(&format!("  {text}\n")), Ok(ticket()));
        // As a phone's keyboard and a message leave it: a capital first, and a line break.
        let (first, rest) = text.split_at(30);
        assert_eq!(Ticket::parse(&format!("M{}\n {rest}", &first[1..])), Ok(ticket()));
    }

    #[test]
    fn other_text_is_not_a_ticket() {
        assert_eq!(Ticket::parse("https://example.com"), Err(TicketError::NotATicket));
        assert_eq!(Ticket::parse("mayfly1:!!!"), Err(TicketError::Unreadable));
        assert_eq!(Ticket::parse("mayfly1:e30"), Err(TicketError::Unreadable));
    }
}
