use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct HostId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeviceId(pub String);

/// Lowercase Crockford Base32 alphabet (`0-9`, `a-z` excluding `i`, `l`, `o`, `u`) used for
/// globally unique `w-<6ch>` session IDs.
pub const SESSION_ID_ALPHABET: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";

/// Number of random Crockford Base32 characters following the `w-` prefix.
pub const SESSION_ID_RANDOM_LEN: usize = 6;

/// Returns whether `b` is a valid lowercase Crockford Base32 character for a generated session ID.
pub const fn is_session_id_char(b: u8) -> bool {
    matches!(
        b,
        b'0'..=b'9'
            | b'a'..=b'h'
            | b'j'
            | b'k'
            | b'm'
            | b'n'
            | b'p'..=b't'
            | b'v'..=b'z'
    )
}

/// Parses a legacy sequential session ID (`w1`, `w24`, `w1412`) into its positive SQLite row id.
pub fn parse_legacy_session_id(raw: &str) -> Option<i64> {
    let digits = raw.strip_prefix('w')?;
    if digits.is_empty() || digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<i64>().ok().filter(|&n| n > 0)
}

/// Returns whether `raw` is a legacy sequential session ID (`w<positive-int>`).
pub fn is_legacy_session_id(raw: &str) -> bool {
    parse_legacy_session_id(raw).is_some()
}

/// Returns whether `raw` is a generated globally unique session ID (`w-<6 Crockford Base32 chars>`).
pub fn is_generated_session_id(raw: &str) -> bool {
    let Some(code) = raw.strip_prefix("w-") else {
        return false;
    };
    code.len() == SESSION_ID_RANDOM_LEN && code.bytes().all(is_session_id_char)
}

/// Returns whether `raw` is a valid Icebow session ID (either generated `w-<6ch>` or legacy `w<n>`).
pub fn valid_session_id(raw: &str) -> bool {
    is_generated_session_id(raw) || is_legacy_session_id(raw)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(pub String);

impl SessionId {
    /// Formats 6 random bytes uniformly into a `w-<6ch>` Crockford Base32 session ID.
    pub fn from_random_bytes(bytes: [u8; SESSION_ID_RANDOM_LEN]) -> Self {
        let mut out = String::with_capacity(2 + SESSION_ID_RANDOM_LEN);
        out.push_str("w-");
        for byte in bytes {
            out.push(SESSION_ID_ALPHABET[(byte & 0x1f) as usize] as char);
        }
        Self(out)
    }

    pub fn is_valid(&self) -> bool {
        valid_session_id(&self.0)
    }

    pub fn is_generated(&self) -> bool {
        is_generated_session_id(&self.0)
    }

    pub fn is_legacy(&self) -> bool {
        is_legacy_session_id(&self.0)
    }

    pub fn legacy_row_id(&self) -> Option<i64> {
        parse_legacy_session_id(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProjectId(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Seq(pub u64);

impl Seq {
    pub fn next(self) -> Seq {
        Seq(self.0.saturating_add(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_legacy_and_generated_session_ids() {
        assert!(valid_session_id("w1"));
        assert!(valid_session_id("w1412"));
        assert!(is_legacy_session_id("w24"));
        assert!(!is_generated_session_id("w24"));
        assert_eq!(parse_legacy_session_id("w24"), Some(24));

        assert!(valid_session_id("w-4k9m2x"));
        assert!(is_generated_session_id("w-4k9m2x"));
        assert!(!is_legacy_session_id("w-4k9m2x"));
        assert_eq!(parse_legacy_session_id("w-4k9m2x"), None);

        for invalid in [
            "",
            "w",
            "w0",
            "w01",
            "w-4k9m2",
            "w-4k9m2xy",
            "w-4k9m2i",
            "w-4k9m2l",
            "w-4k9m2o",
            "w-4k9m2u",
            "w-4K9M2X",
            "../w1",
            "w1/../w2",
            "starting",
        ] {
            assert!(!valid_session_id(invalid), "should reject {invalid:?}");
        }
    }

    #[test]
    fn formats_random_bytes_into_crockford_base32_session_id() {
        let low = SessionId::from_random_bytes([0, 1, 10, 17, 25, 31]);
        assert_eq!(low.0, "w-01ahsz");
        assert!(low.is_generated());
        assert!(low.is_valid());

        // Top 3 bits wrap uniformly via `& 0x1f` without modulo bias.
        let wrapped = SessionId::from_random_bytes([32, 33, 42, 49, 57, 63]);
        assert_eq!(wrapped.0, "w-01ahsz");
    }
}
