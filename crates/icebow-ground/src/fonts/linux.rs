//! Fontconfig font enumeration on Linux via `fc-list`.

use std::collections::HashMap;

use super::{HAN_SAMPLE, HANGUL_SAMPLE, HIRAGANA_SAMPLE, Installed, KATAKANA_SAMPLE, LATIN_PUNCT, locale_candidates};

#[cfg(target_os = "linux")]
const FORMAT: &str = "--format=%{[]family{%{family}\x1f}}\t%{[]familylang{%{familylang}\x1f}}\t%{weight}\t%{slant}\t%{spacing}\t%{symbol}\t%{color}\t%{charset}\n";

#[cfg(target_os = "linux")]
pub(super) fn installed() -> Vec<Installed> {
    let Ok(output) = std::process::Command::new("fc-list").arg(FORMAT).output() else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let locales = env_locales(
        std::env::var("LANGUAGE").ok().as_deref(),
        std::env::var("LC_ALL").ok().as_deref(),
        std::env::var("LC_MESSAGES").ok().as_deref(),
        std::env::var("LANG").ok().as_deref(),
    );
    parse_fc_list(&text, &locales)
}

/// Preferred BCP-47 locale tags from POSIX/GNU locale environment variables.
pub(super) fn env_locales(
    language: Option<&str>,
    lc_all: Option<&str>,
    lc_messages: Option<&str>,
    lang: Option<&str>,
) -> Vec<String> {
    let primary = [lc_all, lc_messages, lang].into_iter().flatten().map(str::trim).find(|value| !value.is_empty());
    let Some(primary) = primary else {
        return Vec::new();
    };
    let primary_tags = locale_candidates(primary);
    if primary_tags.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut extend = |tags: Vec<String>| {
        for tag in tags {
            if !out.iter().any(|existing| existing == &tag) {
                out.push(tag);
            }
        }
    };
    if let Some(list) = language {
        for item in list.split(':') {
            extend(locale_candidates(item));
        }
    }
    extend(primary_tags);
    out
}

/// Parses `fc-list` output produced with our fixed tab- and unit-separator format.
pub(super) fn parse_fc_list(output: &str, locales: &[String]) -> Vec<Installed> {
    let mut best: HashMap<String, (u32, Installed)> = HashMap::new();
    for line in output.lines() {
        let mut fields = line.split('\t');
        let (
            Some(families_raw),
            Some(langs_raw),
            Some(weight_raw),
            Some(slant_raw),
            Some(spacing_raw),
            Some(symbol_raw),
            Some(color_raw),
            Some(charset_raw),
        ) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        )
        else {
            continue;
        };

        if symbol_raw.trim().eq_ignore_ascii_case("true") || color_raw.trim().eq_ignore_ascii_case("true") {
            continue;
        }

        let Some((family, name)) = pick_names(families_raw, langs_raw, locales) else {
            continue;
        };
        // Pango splits family lists on commas even when quoted, so names with commas cannot resolve.
        if family.contains(',') {
            continue;
        }

        let (latin, cjk) = charset_coverage(charset_raw);
        if !latin && !cjk {
            continue;
        }
        // Fontconfig spacing: 90 = dual (e.g. CJK double-width mono), 100 = mono, 110 = charcell.
        let mono = latin && spacing_raw.trim().parse::<u32>().is_ok_and(|spacing| spacing >= 90);

        let score = face_score(weight_raw, slant_raw);
        let key = family.to_lowercase();
        if best.get(&key).is_none_or(|(best_score, _)| score < *best_score) {
            best.insert(key, (score, Installed { family, name, latin, cjk, mono }));
        }
    }
    best.into_values().map(|(_, entry)| entry).collect()
}

fn pick_names(families_raw: &str, langs_raw: &str, locales: &[String]) -> Option<(String, String)> {
    let families: Vec<&str> = families_raw.split('\x1f').map(str::trim).filter(|s| !s.is_empty()).collect();
    if families.is_empty() {
        return None;
    }
    let langs: Vec<&str> = langs_raw.split('\x1f').map(str::trim).collect();
    let pairs: Vec<(&str, &str)> =
        families.iter().enumerate().map(|(i, &fam)| (fam, langs.get(i).copied().unwrap_or(""))).collect();

    let canonical = pairs.iter().find(|(_, lang)| is_english(lang)).map(|(fam, _)| *fam).unwrap_or(families[0]);

    let localized = locales
        .iter()
        .find_map(|pref| pairs.iter().find(|(_, lang)| lang.eq_ignore_ascii_case(pref)).map(|(fam, _)| *fam))
        .unwrap_or(canonical);

    Some((canonical.to_owned(), localized.to_owned()))
}

fn is_english(lang: &str) -> bool {
    let bytes = lang.as_bytes();
    lang.eq_ignore_ascii_case("en") || (bytes.len() > 2 && bytes[..2].eq_ignore_ascii_case(b"en") && bytes[2] == b'-')
}

/// Prefers upright (`slant == 0`) faces nearest fontconfig's regular weight (`80`).
fn face_score(weight_raw: &str, slant_raw: &str) -> u32 {
    let slant = slant_raw.trim().parse::<f64>().unwrap_or(0.0);
    let weight = weight_raw.trim().parse::<f64>().ok().filter(|w| w.is_finite()).unwrap_or(80.0);
    let mut score = ((weight - 80.0).abs() * 10.0).min(10_000.0) as u32;
    if slant != 0.0 {
        score += 100_000;
    }
    score
}

/// Scans fontconfig's hex range list (`20-7e 3041-3096 4e00-9fff`) in one pass for Latin and CJK.
pub(super) fn charset_coverage(charset: &str) -> (bool, bool) {
    let mut upper = 0u32;
    let mut lower = 0u32;
    let mut digits = 0u16;
    let mut punct = 0u16;
    let mut han = 0u16;
    let mut hiragana = 0u16;
    let mut katakana = 0u16;
    let mut hangul = 0u16;

    for token in charset.split_ascii_whitespace() {
        let (lo, hi) = match token.split_once('-') {
            Some((a, b)) => {
                let (Ok(lo), Ok(hi)) = (u32::from_str_radix(a, 16), u32::from_str_radix(b, 16)) else {
                    continue;
                };
                if lo > hi {
                    continue;
                }
                (lo, hi)
            }
            None => {
                let Ok(cp) = u32::from_str_radix(token, 16) else {
                    continue;
                };
                (cp, cp)
            }
        };

        if lo <= 0x7A && hi >= 0x20 {
            upper |= range_bits(lo, hi, 'A' as u32, 26);
            lower |= range_bits(lo, hi, 'a' as u32, 26);
            digits |= range_bits(lo, hi, '0' as u32, 10) as u16;
            punct |= sample_bits(lo, hi, LATIN_PUNCT);
        }
        if lo <= 0xD7A3 && hi >= 0x3040 {
            hiragana |= sample_bits(lo, hi, HIRAGANA_SAMPLE);
            katakana |= sample_bits(lo, hi, KATAKANA_SAMPLE);
            han |= sample_bits(lo, hi, HAN_SAMPLE);
            hangul |= sample_bits(lo, hi, HANGUL_SAMPLE);
        }
    }

    let latin = upper == (1u32 << 26) - 1
        && lower == (1u32 << 26) - 1
        && digits == (1u16 << 10) - 1
        && punct == (1u16 << LATIN_PUNCT.len()) - 1;
    let cjk = han == (1u16 << HAN_SAMPLE.len()) - 1
        || hiragana == (1u16 << HIRAGANA_SAMPLE.len()) - 1
        || katakana == (1u16 << KATAKANA_SAMPLE.len()) - 1
        || hangul == (1u16 << HANGUL_SAMPLE.len()) - 1;
    (latin, cjk)
}

fn range_bits(lo: u32, hi: u32, base: u32, len: u32) -> u32 {
    let start = lo.max(base);
    let end = hi.min(base + len - 1);
    if start > end {
        return 0;
    }
    let width = end - start + 1;
    let mask = if width >= 32 { u32::MAX } else { (1u32 << width) - 1 };
    mask << (start - base)
}

fn sample_bits(lo: u32, hi: u32, sample: &[char]) -> u16 {
    let mut bits = 0u16;
    for (i, &ch) in sample.iter().enumerate() {
        let cp = ch as u32;
        if lo <= cp && cp <= hi {
            bits |= 1u16 << i;
        }
    }
    bits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_ascii_familylang_does_not_panic_in_is_english_or_pick_names() {
        assert!(!is_english("中文"));
        assert!(!is_english("日本語"));
        assert!(is_english("en"));
        assert!(is_english("en-US"));
        assert!(is_english("EN-gb"));
        assert!(!is_english("eng"));
        let picked = pick_names("Noto Sans CJK\x1f思源黑体", "中文\x1fzh-cn", &["zh-cn".into()]);
        assert_eq!(picked, Some(("Noto Sans CJK".into(), "思源黑体".into())));
    }
}
