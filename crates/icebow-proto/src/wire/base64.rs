use std::fmt;

use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{Error, Visitor},
};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Bytes(pub Vec<u8>);

impl Serialize for Bytes {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&to_base64(&self.0))
    }
}

impl<'de> Deserialize<'de> for Bytes {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        from.deserialize_str(Written)
    }
}

/// Reads bytes straight from the frame's own text, without a copy of it first.
struct Written;

impl Visitor<'_> for Written {
    type Value = Bytes;

    fn expecting(&self, to: &mut fmt::Formatter) -> fmt::Result {
        to.write_str("bytes written as base64")
    }

    fn visit_str<E: Error>(self, text: &str) -> Result<Bytes, E> {
        from_base64(text).map(Bytes).ok_or_else(|| E::custom("bytes are written as base64"))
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

/// What each byte of base64 stands for, `NOT_A_LETTER` for one that is not in it.
const VALUES: [u8; 256] = {
    let mut values = [NOT_A_LETTER; 256];
    let mut at = 0;
    while at < LETTERS.len() {
        values[LETTERS[at] as usize] = at as u8;
        at += 1;
    }
    values
};

/// Above every value of six bits, so that one of these among several shows in all of them together.
const NOT_A_LETTER: u8 = 0x80;

fn to_base64(bytes: &[u8]) -> String {
    let mut text = vec![b'='; bytes.len().div_ceil(3) * 4];
    let (threes, rest) = bytes.as_chunks::<3>();
    let (fours, _) = text.as_chunks_mut::<4>();
    for (four, three) in fours.iter_mut().zip(threes) {
        *four = four_of(*three);
    }
    if let Some(last) = fours.get_mut(threes.len()) {
        let mut three = [0; 3];
        three[..rest.len()].copy_from_slice(rest);
        last[..=rest.len()].copy_from_slice(&four_of(three)[..=rest.len()]);
    }
    String::from_utf8(text).expect("base64 is ASCII")
}

fn four_of(three: [u8; 3]) -> [u8; 4] {
    let all = u32::from_be_bytes([0, three[0], three[1], three[2]]);
    [18, 12, 6, 0].map(|at| LETTERS[(all >> at & 63) as usize])
}

fn from_base64(text: &str) -> Option<Vec<u8>> {
    let (fours, rest) = text.as_bytes().as_chunks::<4>();
    if !rest.is_empty() {
        return None;
    }
    let Some((last, before)) = fours.split_last() else { return Some(Vec::new()) };
    let padded = last.iter().rev().take_while(|letter| **letter == b'=').count();
    if padded > 2 {
        return None;
    }
    let mut last = *last;
    for letter in last.iter_mut().rev().take(padded) {
        *letter = b'A';
    }
    let mut bytes = vec![0; fours.len() * 3];
    let mut seen = 0;
    for (three, four) in bytes.as_chunks_mut::<3>().0.iter_mut().zip(before.iter().chain([&last])) {
        let [a, b, c, d] = four.map(|letter| VALUES[letter as usize]);
        seen |= a | b | c | d;
        *three = [a << 2 | b >> 4, b << 4 | c >> 2, c << 6 | d];
    }
    let (_, past) = bytes.split_at(bytes.len() - padded);
    let is_whole = seen & NOT_A_LETTER == 0 && past.iter().all(|byte| *byte == 0);
    bytes.truncate(bytes.len() - padded);
    is_whole.then_some(bytes)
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
        assert_eq!(from_base64("===="), None);
        assert_eq!(from_base64("Zm9="), None);
        assert_eq!(from_base64("Zh=="), None);
        for letter in 0..=255_u8 {
            let text: String = ['Z', 'm', letter as char, 'v'].iter().collect();
            let known = LETTERS.contains(&letter) && letter.is_ascii();
            assert_eq!(from_base64(&text).is_some(), known, "{text:?}");
        }
    }

    #[test]
    #[ignore = "a measurement: run with --release --ignored --nocapture"]
    fn how_fast_a_terminal_frame_reads_back() {
        let bytes: Vec<u8> = (0..256 * 1024_u32).map(|at| (at.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
        let wire = serde_json::to_string(&Bytes(bytes.clone())).unwrap();
        let rounds = 200;
        let began = std::time::Instant::now();
        for _ in 0..rounds {
            assert_eq!(std::hint::black_box(serde_json::from_str::<Bytes>(&wire).unwrap()).0.len(), bytes.len());
        }
        let read = began.elapsed();
        let began = std::time::Instant::now();
        for _ in 0..rounds {
            assert_eq!(std::hint::black_box(to_base64(&bytes)).len(), wire.len() - 2);
        }
        let mib = (rounds * bytes.len()) as f64 / (1024.0 * 1024.0);
        eprintln!(
            "read {:.0} MiB/s, written {:.0} MiB/s",
            mib / read.as_secs_f64(),
            mib / began.elapsed().as_secs_f64()
        );
    }
}
