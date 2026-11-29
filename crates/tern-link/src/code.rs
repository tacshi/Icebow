//! The eight digits a host shows while it takes a new device on its own network.

use std::fmt;

/// How many digits a code has: about 27 bits, which is enough when each guess has to be made
/// against the host itself (`pairing`), three at most.
const DIGITS: usize = 8;

/// What a code is written after in a link: the QR code a host shows is one, and so is the
/// long code, which carries more after the same mark.
pub(crate) const LINK: &str = "tern1:";

/// A pairing code: eight digits, made at random by the host that shows it.
#[derive(Clone, PartialEq, Eq)]
pub struct Code(String);

impl Code {
    /// A code nobody could predict.
    pub(crate) fn new() -> Code {
        // The largest multiple of the codes there are that a u64 holds: below it, every code
        // is as likely as any other.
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

    /// Reads a code as a person types it, or as its QR code says it: eight digits, with any
    /// spaces or dashes between them, after `tern1:` or not.
    pub fn parse(text: &str) -> Option<Code> {
        let text = text.trim();
        let text = match text.get(..LINK.len()) {
            Some(start) if start.eq_ignore_ascii_case(LINK) => &text[LINK.len()..],
            _ => text,
        };
        let digits: String = text.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
        (digits.len() == DIGITS && digits.bytes().all(|b| b.is_ascii_digit())).then_some(Code(digits))
    }

    /// The digits and nothing else.
    pub fn digits(&self) -> &str {
        &self.0
    }

    /// The code as its QR code holds it: a link a phone's camera opens Tern with.
    pub fn link(&self) -> String {
        format!("{LINK}{}", self.0)
    }
}

/// As a person reads it: two groups of four.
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
        // Two codes are not the same code, but for one time in a hundred million.
        assert_ne!(Code::new(), Code::new());
    }

    #[test]
    fn a_code_reads_back_as_a_person_types_it_or_a_camera_sees_it() {
        let code = Code("01234567".into());
        assert_eq!(Code::parse("0123 4567"), Some(code.clone()));
        assert_eq!(Code::parse(" 0123-4567\n"), Some(code.clone()));
        assert_eq!(Code::parse("01234567"), Some(code.clone()));
        assert_eq!(Code::parse(&code.link()), Some(code.clone()));
        assert_eq!(Code::parse("TERN1:01234567"), Some(code));
        // Seven digits, nine, letters, and the long code are not one.
        for other in ["0123456", "012345678", "0123 456a", "", "tern1:eyJob3N0Ijoi"] {
            assert_eq!(Code::parse(other), None, "{other}");
        }
    }
}
