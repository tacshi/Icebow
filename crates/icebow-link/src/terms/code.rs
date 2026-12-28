use std::fmt;

const DIGITS: usize = 8;

pub(crate) const LINK: &str = "icebow1:";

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
        let text = text.trim();
        let text = match text.get(..LINK.len()) {
            Some(start) if start.eq_ignore_ascii_case(LINK) => &text[LINK.len()..],
            _ => text,
        };
        let digits: String = text.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
        (digits.len() == DIGITS && digits.bytes().all(|b| b.is_ascii_digit())).then_some(Code(digits))
    }

    pub fn digits(&self) -> &str {
        &self.0
    }

    pub fn link(&self) -> String {
        format!("{LINK}{}", self.0)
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
}
