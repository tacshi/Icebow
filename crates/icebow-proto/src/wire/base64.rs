use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Bytes(pub Vec<u8>);

impl Serialize for Bytes {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&to_base64(&self.0))
    }
}

impl<'de> Deserialize<'de> for Bytes {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let text = String::deserialize(from)?;
        from_base64(&text).map(Bytes).ok_or_else(|| D::Error::custom("bytes are written as base64"))
    }
}

impl Bytes {
    pub fn base64(&self) -> String {
        to_base64(&self.0)
    }

    /// The bytes `text` writes as base64, `None` when it is not base64.
    pub fn from_base64(text: &str) -> Option<Self> {
        from_base64(text).map(Self)
    }
}

const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn to_base64(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for three in bytes.chunks(3) {
        let all = u32::from(three[0]) << 16
            | u32::from(three.get(1).copied().unwrap_or(0)) << 8
            | u32::from(three.get(2).copied().unwrap_or(0));
        let letter = |at: u32| LETTERS[(all >> at & 63) as usize] as char;
        text.push(letter(18));
        text.push(letter(12));
        text.push(if three.len() > 1 { letter(6) } else { '=' });
        text.push(if three.len() > 2 { letter(0) } else { '=' });
    }
    text
}

fn from_base64(text: &str) -> Option<Vec<u8>> {
    let text = text.as_bytes();
    if !text.len().is_multiple_of(4) {
        return None;
    }
    let value = |letter: u8| LETTERS.iter().position(|known| *known == letter).map(|at| at as u32);
    let mut bytes = Vec::with_capacity(text.len() / 4 * 3);
    for (at, four) in text.chunks(4).enumerate() {
        let padded = four.iter().rev().take_while(|letter| **letter == b'=').count();
        if padded > 2 || (padded > 0 && (at + 1) * 4 != text.len()) {
            return None;
        }
        let mut all = 0;
        for letter in &four[..4 - padded] {
            all = all << 6 | value(*letter)?;
        }
        if (padded == 1 && (all & 0b11) != 0) || (padded == 2 && (all & 0b1111) != 0) {
            return None;
        }
        all <<= 6 * padded as u32;
        bytes.extend_from_slice(&all.to_be_bytes()[1..4 - padded]);
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_read_back_as_they_were_written() {
        for bytes in [&b""[..], b"f", b"fo", b"foo", b"foob", b"fooba", b"foobar", &[0, 255, 254, 3, 128]] {
            assert_eq!(from_base64(&to_base64(bytes)).as_deref(), Some(bytes));
        }
        assert_eq!(to_base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(to_base64(b"fo"), "Zm8=");
        assert_eq!(to_base64(b"f"), "Zg==");
    }

    #[test]
    fn a_frame_carries_them_as_text() {
        let wire = serde_json::to_string(&Bytes(b"foobar".to_vec())).unwrap();
        assert_eq!(wire, "\"Zm9vYmFy\"");
        assert_eq!(serde_json::from_str::<Bytes>(&wire).unwrap(), Bytes(b"foobar".to_vec()));
        assert!(serde_json::from_str::<Bytes>("\"not base64!\"").is_err());
    }

    #[test]
    fn what_is_not_base64_is_refused() {
        assert_eq!(from_base64("Zm9"), None);
        assert_eq!(from_base64("Zm9v!mFy"), None);
        assert_eq!(from_base64("Zg==Zg=="), None);
        assert_eq!(from_base64("Z==="), None);
        assert_eq!(from_base64("Zm9="), None);
        assert_eq!(from_base64("Zh=="), None);
    }
}
