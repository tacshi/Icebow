//! The font families installed on the device the app runs on.

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod apple;
#[cfg(any(target_os = "linux", test))]
mod linux;
#[cfg(target_os = "windows")]
mod windows;

/// A font family the text engine can draw with by [`Self::family`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    /// What a `font-family` list names it by.
    pub family: String,
    /// What the person knows it as, in the system's language: 苹方-简 for PingFang SC.
    pub name: String,
    /// Whether it has Latin letters, digits and signs.
    pub latin: bool,
    /// Whether it has Chinese characters, kana or hangul.
    pub cjk: bool,
    /// Whether its Latin letters are all one width, as code and the terminal need.
    pub mono: bool,
}

/// The families installed here, each once, by name. None where the system does not tell, or has
/// none the text engine could draw with. Reads the system's fonts, so call it off the main thread.
pub fn installed() -> Vec<Installed> {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        finalize(apple::installed())
    }
    #[cfg(target_os = "windows")]
    {
        finalize(windows::installed())
    }
    #[cfg(target_os = "linux")]
    {
        finalize(linux::installed())
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "windows", target_os = "linux")))]
    {
        Vec::new()
    }
}

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "windows", target_os = "linux", test))]
const LATIN_PUNCT: &[char] = &[' ', '.', ',', '-', '!', '?', ':', '(', ')', '\''];

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "windows", target_os = "linux", test))]
const HAN_SAMPLE: &[char] = &['一', '中', '人', '大', '日', '月', '水', '文', '字', '年'];

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "windows", target_os = "linux", test))]
const HIRAGANA_SAMPLE: &[char] = &['あ', 'い', 'う', 'え', 'お', 'の', 'ん'];

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "windows", target_os = "linux", test))]
const KATAKANA_SAMPLE: &[char] = &['ア', 'イ', 'ウ', 'エ', 'オ', 'ン'];

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "windows", target_os = "linux", test))]
const HANGUL_SAMPLE: &[char] = &['가', '나', '다', '라', '마', '한', '글'];

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "windows", test))]
const MONO_SAMPLE: &[char] = &[' ', 'i', 'l', 'I', 'm', 'W', '0', '1', '.', '-'];

/// Whether a font covers ordinary Latin letters, digits, space and basic punctuation.
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "windows", test))]
fn is_latin(has: impl Fn(char) -> bool) -> bool {
    ('A'..='Z').all(&has) && ('a'..='z').all(&has) && ('0'..='9').all(&has) && LATIN_PUNCT.iter().copied().all(has)
}

/// Whether a font covers Han, Hiragana, Katakana or Hangul.
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "windows", test))]
fn is_cjk(has: impl Fn(char) -> bool) -> bool {
    HAN_SAMPLE.iter().copied().all(&has)
        || HIRAGANA_SAMPLE.iter().copied().all(&has)
        || KATAKANA_SAMPLE.iter().copied().all(&has)
        || HANGUL_SAMPLE.iter().copied().all(&has)
}

/// Whether the measured advances of [`MONO_SAMPLE`] are all equal (within 1% rounding).
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "windows", test))]
fn advances_are_mono(advances: &[f64]) -> bool {
    let Some(&first) = advances.first() else {
        return false;
    };
    if !first.is_finite() || first <= 0.0 {
        return false;
    }
    let tolerance = first * 0.01;
    advances.iter().all(|&advance| advance.is_finite() && (advance - first).abs() <= tolerance)
}

/// Drops empty or unusable entries, keeps each family once, and sorts by `name` ignoring case.
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "windows", target_os = "linux", test))]
fn finalize(entries: Vec<Installed>) -> Vec<Installed> {
    let mut seen = std::collections::HashSet::with_capacity(entries.len());
    let mut out = Vec::with_capacity(entries.len());
    for mut entry in entries {
        if entry.family.trim().is_empty() || (!entry.latin && !entry.cjk) {
            continue;
        }
        entry.mono &= entry.latin;
        if entry.name.trim().is_empty() {
            entry.name = entry.family.clone();
        }
        if seen.insert(entry.family.to_lowercase()) {
            out.push(entry);
        }
    }
    out.sort_by_cached_key(|font| {
        (font.name.to_lowercase(), font.name.clone(), font.family.to_lowercase(), font.family.clone())
    });
    out
}

/// Expands a locale tag (such as `zh_CN.UTF-8` or `zh-Hans-CN`) into lowercase BCP-47 tags
/// ordered from most specific to fallback, matching font name tables on Windows and fontconfig.
#[cfg(any(target_os = "windows", target_os = "linux", test))]
fn locale_candidates(raw: &str) -> Vec<String> {
    let base = raw.split(['.', '@']).next().unwrap_or("").trim().replace('_', "-").to_ascii_lowercase();
    if base.is_empty() || base == "c" || base == "posix" {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut push = |tag: &str| {
        if !tag.is_empty() && !out.iter().any(|existing: &String| existing == tag) {
            out.push(tag.to_owned());
        }
    };
    push(&base);

    let parts: Vec<&str> = base.split('-').filter(|p| !p.is_empty()).collect();
    if parts.first() == Some(&"zh") {
        let has_hans = parts.contains(&"hans") || parts.contains(&"cn") || parts.contains(&"sg");
        let has_hk = parts.contains(&"hk") || parts.contains(&"mo");
        let has_hant = parts.contains(&"hant") || parts.contains(&"tw") || has_hk;
        if has_hk {
            push("zh-hk");
            push("zh-tw");
            push("zh-hant");
        } else if has_hant {
            push("zh-tw");
            push("zh-hant");
        } else if has_hans {
            push("zh-cn");
            push("zh-hans");
        }
    } else if parts.len() == 1 {
        if parts[0] == "ja" {
            push("ja-jp");
        } else if parts[0] == "ko" {
            push("ko-kr");
        }
    }

    if parts.len() >= 3 && parts[1].len() == 4 {
        push(&format!("{}-{}", parts[0], parts[2]));
    }
    if parts.len() >= 2 {
        push(parts[0]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn font(family: &str, name: &str, latin: bool, cjk: bool, mono: bool) -> Installed {
        Installed { family: family.to_owned(), name: name.to_owned(), latin, cjk, mono }
    }

    #[test]
    fn finalize_filters_dedups_and_sorts() {
        let result = finalize(vec![
            font("", "Empty", true, false, false),
            font("   ", "Blank", true, false, false),
            font("NoScript", "NoScript", false, false, false),
            font("zeta", "zeta", true, false, false),
            font("Alpha", "", true, false, true),
            font("alpha", "Duplicate", true, true, false),
            font("CjkFixed", "CJK Fixed", false, true, true),
            font("PingFang SC", "苹方-简", true, true, false),
            font("Baskerville", "baskerville", true, false, false),
        ]);

        assert_eq!(
            result,
            vec![
                font("Alpha", "Alpha", true, false, true),
                font("Baskerville", "baskerville", true, false, false),
                font("CjkFixed", "CJK Fixed", false, true, false),
                font("zeta", "zeta", true, false, false),
                font("PingFang SC", "苹方-简", true, true, false),
            ]
        );
    }

    #[test]
    fn coverage_classifies_latin_cjk_and_symbols() {
        let ascii = |ch: char| (' '..='~').contains(&ch);
        assert!(is_latin(ascii));
        assert!(!is_cjk(ascii));

        // Digits and symbols only (as in emoji keycaps) must not count as Latin.
        let emoji_like = |ch: char| ch.is_ascii_digit() || matches!(ch, ' ' | '#' | '*');
        assert!(!is_latin(emoji_like));
        assert!(!is_cjk(emoji_like));

        // Private-use icon font must come out neither.
        let pua_icon = |ch: char| ('\u{E000}'..='\u{F8FF}').contains(&ch);
        assert!(!is_latin(pua_icon));
        assert!(!is_cjk(pua_icon));

        // Any single CJK script suffices; a lone stray ideograph does not.
        assert!(is_cjk(|ch| ('\u{4E00}'..='\u{9FFF}').contains(&ch)));
        assert!(is_cjk(|ch| ('\u{3040}'..='\u{309F}').contains(&ch)));
        assert!(is_cjk(|ch| ('\u{30A0}'..='\u{30FF}').contains(&ch)));
        assert!(is_cjk(|ch| ('\u{AC00}'..='\u{D7A3}').contains(&ch)));
        assert!(!is_cjk(|ch| ch == '一'));
    }

    #[test]
    fn advances_mono_detection() {
        assert!(advances_are_mono(&[9.6, 9.6, 9.6, 9.6]));
        assert!(advances_are_mono(&[600.0, 601.0, 599.0, 600.0]));
        assert!(!advances_are_mono(&[4.0, 3.5, 14.0, 9.0]));
        assert!(!advances_are_mono(&[600.0, 600.0, 900.0, 600.0]));
        assert!(!advances_are_mono(&[]));
        assert!(!advances_are_mono(&[0.0, 0.0]));
        assert!(!advances_are_mono(&[9.6, f64::NAN]));
    }

    #[test]
    fn locale_candidates_expand_common_tags() {
        assert_eq!(locale_candidates("zh_CN.UTF-8"), ["zh-cn", "zh-hans", "zh"]);
        assert_eq!(locale_candidates("zh-Hans-CN"), ["zh-hans-cn", "zh-cn", "zh-hans", "zh"]);
        assert_eq!(locale_candidates("zh-Hant-TW"), ["zh-hant-tw", "zh-tw", "zh-hant", "zh"]);
        assert_eq!(locale_candidates("zh-Hant-HK"), ["zh-hant-hk", "zh-hk", "zh-tw", "zh-hant", "zh"]);
        assert_eq!(locale_candidates("ja_JP.UTF-8"), ["ja-jp", "ja"]);
        assert_eq!(locale_candidates("ko"), ["ko", "ko-kr"]);
        assert!(locale_candidates("C.UTF-8").is_empty());
        assert!(locale_candidates("POSIX").is_empty());
    }

    #[test]
    fn linux_env_locales_precedence() {
        assert_eq!(
            linux::env_locales(Some("zh_CN:ja"), None, None, Some("en_US.UTF-8")),
            ["zh-cn", "zh-hans", "zh", "ja", "ja-jp", "en-us", "en"]
        );
        assert_eq!(linux::env_locales(None, Some("ja_JP.UTF-8"), Some("en_US"), Some("zh_CN")), ["ja-jp", "ja"]);
        assert!(linux::env_locales(Some("zh_CN"), Some("C"), None, Some("zh_CN.UTF-8")).is_empty());
    }

    #[test]
    fn linux_fc_list_parsing_and_filtering() {
        let sample = concat!(
            // Regular and italic faces of the same family (regular should win).
            "Noto Sans CJK SC\x1f思源黑体 CN\x1fNoto Sans CJK SC Bold\x1f\t",
            "en\x1fzh-cn\x1fen\x1f\t200\t100\t\tFalse\tFalse\t20-7e 4e00-9fff\n",
            "Noto Sans CJK SC\x1f思源黑体 CN\x1f\t",
            "en\x1fzh-cn\x1f\t80\t0\t\tFalse\tFalse\t20-7e 4e00-9fff\n",
            // Dual-width (spacing 90) CJK + Latin mono font.
            "Sarasa Mono SC\x1f更纱黑体 Mono SC\x1f\t",
            "en\x1fzh-cn\x1f\t80\t0\t90\tFalse\tFalse\t20-7e 4e00-9fff\n",
            // Pure Latin mono font (spacing 100) with fractional variable weight.
            "JetBrains Mono\x1f\ten\x1f\t47.0325\t0\t100\tFalse\tFalse\t20-7e\n",
            // CJK-only fixed-width font: cjk=true, latin=false, mono=false.
            "HanFixed\x1f\ten\x1f\t80\t0\t100\tFalse\tFalse\t4e00-9fff\n",
            // Kana-only font and Hangul-only font.
            "KanaOnly\x1f\ten\x1f\t80\t0\t\tFalse\tFalse\t3041-3096\n",
            "HangulOnly\x1f\ten\x1f\t80\t0\t\tFalse\tFalse\tac00-d7a3\n",
            // Excluded: comma in name, symbol, color emoji, PUA icon, malformed line.
            "ACME, Inc\x1f\ten\x1f\t80\t0\t\tFalse\tFalse\t20-7e\n",
            "Wingdings\x1f\ten\x1f\t80\t0\t\tTrue\tFalse\t20-7e\n",
            "Noto Color Emoji\x1f\ten\x1f\t80\t0\t100\tFalse\tTrue\t20 30-39\n",
            "Icons\x1f\ten\x1f\t80\t0\t100\tFalse\tFalse\te000-f8ff\n",
            "malformed line without tabs\n",
        );

        let locales = locale_candidates("zh_CN.UTF-8");
        let parsed = finalize(linux::parse_fc_list(sample, &locales));
        assert_eq!(
            parsed,
            vec![
                font("HanFixed", "HanFixed", false, true, false),
                font("HangulOnly", "HangulOnly", false, true, false),
                font("JetBrains Mono", "JetBrains Mono", true, false, true),
                font("KanaOnly", "KanaOnly", false, true, false),
                font("Noto Sans CJK SC", "思源黑体 CN", true, true, false),
                font("Sarasa Mono SC", "更纱黑体 Mono SC", true, true, true),
            ]
        );
    }

    #[test]
    fn linux_charset_coverage_edge_cases() {
        assert_eq!(linux::charset_coverage(""), (false, false));
        assert_eq!(linux::charset_coverage("zz-yy 90-10"), (false, false));
        assert_eq!(linux::charset_coverage("20-7e"), (true, false));
        assert_eq!(linux::charset_coverage("30a2 30a4 30a6 30a8 30aa 30f3"), (false, true));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_system_fonts_classification() {
        // Call off the main thread and verify repeated calls agree.
        let handle = std::thread::spawn(|| {
            let start = std::time::Instant::now();
            let list = installed();
            (list, start.elapsed())
        });
        let (list, elapsed) = handle.join().expect("worker thread panicked");
        let again = installed();
        assert_eq!(list, again);
        assert!(!list.is_empty());
        assert!(elapsed.as_secs() < 5, "unexpectedly slow font scan: {elapsed:?}");

        let by_family = |family: &str| list.iter().find(|f| f.family == family);

        let pingfang = by_family("PingFang SC").expect("PingFang SC should be installed");
        assert!(pingfang.cjk, "PingFang SC should be CJK");

        let helvetica = by_family("Helvetica").expect("Helvetica should be installed");
        assert!(helvetica.latin, "Helvetica should be Latin");
        assert!(!helvetica.cjk, "Helvetica should not be CJK");
        assert!(!helvetica.mono, "Helvetica should not be mono");

        let menlo = by_family("Menlo").expect("Menlo should be installed");
        assert!(menlo.latin, "Menlo should be Latin");
        assert!(menlo.mono, "Menlo should be mono");

        for excluded in [
            "Apple Color Emoji",
            "Symbol",
            "Zapf Dingbats",
            "Wingdings",
            "Webdings",
            "Bodoni Ornaments",
            "Apple Braille",
            "STIX Two Math",
        ] {
            assert!(by_family(excluded).is_none(), "{excluded} should be excluded");
        }

        // Invariants: no hidden families, no duplicates, sorted by name ignoring case, mono => latin.
        let mut seen = std::collections::HashSet::new();
        for f in &list {
            assert!(!f.family.starts_with('.'), "hidden family {:?}", f.family);
            assert!(f.latin || f.cjk, "unusable family {:?}", f.family);
            assert!(!f.mono || f.latin, "non-latin mono {:?}", f.family);
            assert!(!f.name.is_empty(), "empty name for {:?}", f.family);
            assert!(seen.insert(f.family.to_lowercase()), "duplicate family {:?}", f.family);
        }
        let names_lower: Vec<String> = list.iter().map(|f| f.name.to_lowercase()).collect();
        let mut sorted = names_lower.clone();
        sorted.sort();
        assert_eq!(names_lower, sorted);

        eprintln!("macOS installed families: {} in {elapsed:?}", list.len());
    }
}
