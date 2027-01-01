//! What pairs a device with a host: a code of a few digits for one nearby, and a long one for one that may be
//! anywhere. Only [`Given`] knows how each is written.

use std::fmt;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use icebow_proto::HostId;
use serde::{Deserialize, Serialize};

const DIGITS: usize = 8;

/// What each starts with where a camera or a page may come upon it.
const LINK: &str = "icebow1:";

#[derive(Clone, PartialEq, Eq)]
pub struct Code(String);

impl Code {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn new() -> Code {
        const CODES: u64 = 10_u64.pow(DIGITS as u32);
        let fair = u64::MAX - u64::MAX % CODES;
        loop {
            let mut bytes = [0; 8];
            getrandom::fill(&mut bytes).expect("the system gives random bytes");
            let drawn = u64::from_le_bytes(bytes);
            if drawn < fair {
                return Code(format!("{:0width$}", drawn % CODES, width = DIGITS));
            }
        }
    }

    pub fn parse(text: &str) -> Option<Code> {
        Given::near(text)
    }

    pub fn digits(&self) -> &str {
        &self.0
    }

    pub fn link(&self) -> String {
        Given::near_link(self)
    }
}

impl fmt::Display for Code {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (first, last) = self.0.split_at(DIGITS / 2);
        write!(out, "{first} {last}")
    }
}

impl fmt::Debug for Code {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "Code({self})")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    pub host: HostId,
    pub reach: Vec<String>,
    pub secret: String,
}

impl Ticket {
    pub fn to_text(&self) -> String {
        Given::far_link(self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Given {
    Near(Code),
    Far(Ticket),
}

impl Given {
    pub fn parse(text: &str) -> Result<Given, NotACode> {
        if let Some(code) = Self::near(text) {
            return Ok(Given::Near(code));
        }
        let text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        let body = Self::after_link(&text).ok_or(NotACode::Other)?;
        let json = URL_SAFE_NO_PAD.decode(body).map_err(|_| NotACode::Unreadable)?;
        serde_json::from_slice(&json).map(Given::Far).map_err(|_| NotACode::Unreadable)
    }

    fn near(text: &str) -> Option<Code> {
        let text = text.trim();
        let digits = Self::after_link(text).unwrap_or(text);
        let digits: String = digits.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
        (digits.len() == DIGITS && digits.bytes().all(|b| b.is_ascii_digit())).then_some(Code(digits))
    }

    fn after_link(text: &str) -> Option<&str> {
        let (start, rest) = text.split_at_checked(LINK.len())?;
        start.eq_ignore_ascii_case(LINK).then_some(rest)
    }

    fn near_link(code: &Code) -> String {
        format!("{LINK}{}", code.0)
    }

    fn far_link(ticket: &Ticket) -> String {
        let json = serde_json::to_vec(ticket).expect("a ticket is plain data");
        format!("{LINK}{}", URL_SAFE_NO_PAD.encode(json))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum NotACode {
    Other,
    Unreadable,
}

impl fmt::Display for NotACode {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NotACode::Other => write!(out, "That is not a pairing code. A code is 8 digits."),
            NotACode::Unreadable => {
                write!(out, "That pairing code is from a version of Icebow this one cannot read. Update the older one.")
            }
        }
    }
}

impl std::error::Error for NotACode {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_is_eight_digits_read_in_two_groups() {
        let code = Code::new();
        assert_eq!(code.digits().len(), 8);
        assert!(code.digits().bytes().all(|b| b.is_ascii_digit()));
        let shown = code.to_string();
        assert_eq!(shown.len(), 9);
        assert_eq!(shown.as_bytes()[4], b' ');
        assert_ne!(Code::new(), Code::new());
    }

    #[test]
    fn a_code_reads_back_as_a_person_types_it_or_a_camera_sees_it() {
        let code = Code("01234567".into());
        assert_eq!(Code::parse("0123 4567"), Some(code.clone()));
        assert_eq!(Code::parse(" 0123-4567\n"), Some(code.clone()));
        assert_eq!(Code::parse("01234567"), Some(code.clone()));
        assert_eq!(Code::parse(&code.link()), Some(code.clone()));
        assert_eq!(Code::parse("ICEBOW1:01234567"), Some(code));
        for other in ["0123456", "012345678", "0123 456a", "", "icebow1:eyJob3N0Ijoi"] {
            assert_eq!(Code::parse(other), None, "{other}");
        }
    }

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
        assert!(text.starts_with("icebow1:"));
        assert_eq!(Given::parse(&format!("  {text}\n")), Ok(Given::Far(ticket())));
        let (first, rest) = text.split_at(30);
        assert_eq!(Given::parse(&format!("I{}\n {rest}", &first[1..])), Ok(Given::Far(ticket())));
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
        assert_eq!(Given::parse("icebow1:!!!"), Err(NotACode::Unreadable));
        assert_eq!(Given::parse("icebow1:e30"), Err(NotACode::Unreadable));
    }
}
