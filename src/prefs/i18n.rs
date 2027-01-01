//! Internationalization (i18n) for Icebow: bundled locale catalogs, locale selection,
//! reactive translation helpers, and fallback resolution across platforms.

use std::{
    collections::HashMap,
    fmt::Display,
    rc::Rc,
    sync::{
        OnceLock,
        atomic::{AtomicU8, Ordering},
    },
};

use nsh_core::{
    element::{IntoReactive, Reactive},
    i18n::Translations,
    platform::Locale,
    prelude::*,
};

mod host_words;
mod plugins;
pub(crate) use host_words::{said, said_changes, verb};
pub(crate) use plugins::{
    plugin_action_label, plugin_canvas_slug, plugin_canvas_title, plugin_command_description,
    plugin_config_description, plugin_config_label, plugin_config_option_about, plugin_config_option_name,
    plugin_description, plugin_dock_label, plugin_name, plugin_recognizer_name, plugin_secret_description,
    plugin_secret_label, plugin_source_label, plugin_source_placeholder,
};

const EN_JSON: &str = include_str!("../../locales/en.json");
const ZH_HANS_JSON: &str = include_str!("../../locales/zh-Hans.json");
const ZH_HANT_JSON: &str = include_str!("../../locales/zh-Hant.json");
const JA_JSON: &str = include_str!("../../locales/ja.json");
const KO_JSON: &str = include_str!("../../locales/ko.json");
const FR_JSON: &str = include_str!("../../locales/fr.json");
const ES_JSON: &str = include_str!("../../locales/es.json");

/// Supported display language preference; `System` follows the OS language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub(crate) enum AppLanguage {
    #[default]
    System = 0,
    En = 1,
    ZhHans = 2,
    ZhHant = 3,
    Ja = 4,
    Ko = 5,
    Fr = 6,
    Es = 7,
}

impl AppLanguage {
    pub(crate) const ALL: [AppLanguage; 8] = [
        AppLanguage::System,
        AppLanguage::En,
        AppLanguage::ZhHans,
        AppLanguage::ZhHant,
        AppLanguage::Ja,
        AppLanguage::Ko,
        AppLanguage::Fr,
        AppLanguage::Es,
    ];

    pub(crate) fn key(self) -> &'static str {
        match self {
            AppLanguage::System => "system",
            AppLanguage::En => "en",
            AppLanguage::ZhHans => "zh-Hans",
            AppLanguage::ZhHant => "zh-Hant",
            AppLanguage::Ja => "ja",
            AppLanguage::Ko => "ko",
            AppLanguage::Fr => "fr",
            AppLanguage::Es => "es",
        }
    }

    pub(crate) fn from_key(raw: &str) -> Option<Self> {
        let normalized = raw.trim().replace('_', "-").to_ascii_lowercase();
        match normalized.as_str() {
            "system" | "auto" => Some(AppLanguage::System),
            "en" | "en-us" | "en-gb" => Some(AppLanguage::En),
            "zh-hans" | "zh-hans-cn" | "zh-hans-sg" | "zh-cn" | "zh-sg" | "zh" => Some(AppLanguage::ZhHans),
            "zh-hant" | "zh-hant-tw" | "zh-hant-hk" | "zh-hant-mo" | "zh-tw" | "zh-hk" | "zh-mo" => {
                Some(AppLanguage::ZhHant)
            }
            "ja" | "ja-jp" => Some(AppLanguage::Ja),
            "ko" | "ko-kr" => Some(AppLanguage::Ko),
            "fr" | "fr-fr" | "fr-ca" => Some(AppLanguage::Fr),
            "es" | "es-es" | "es-419" | "es-mx" => Some(AppLanguage::Es),
            _ => None,
        }
    }

    /// BCP 47 locale passed to `nsh_core::i18n::set_locale`; `None` follows the OS.
    pub(crate) fn locale(self) -> Option<Locale> {
        match self {
            AppLanguage::System => None,
            _ => Locale::parse(self.key()),
        }
    }

    /// Language name shown in the language picker: native name for explicit languages so users can
    /// always recognize their own language regardless of the current UI locale.
    pub(crate) fn picker_name(self) -> SharedString {
        match self {
            AppLanguage::System => tr("language.system"),
            AppLanguage::En => SharedString::from("English"),
            AppLanguage::ZhHans => SharedString::from("简体中文"),
            AppLanguage::ZhHant => SharedString::from("繁體中文"),
            AppLanguage::Ja => SharedString::from("日本語"),
            AppLanguage::Ko => SharedString::from("한국어"),
            AppLanguage::Fr => SharedString::from("Français"),
            AppLanguage::Es => SharedString::from("Español"),
        }
    }

    /// Secondary description for the language picker; omitted when it would repeat the native name.
    pub(crate) fn picker_about(self) -> SharedString {
        if self == AppLanguage::System {
            return tr("language.system_about");
        }
        let localized = match self {
            AppLanguage::System => return SharedString::default(),
            AppLanguage::En => tr("language.en"),
            AppLanguage::ZhHans => tr("language.zh_hans"),
            AppLanguage::ZhHant => tr("language.zh_hant"),
            AppLanguage::Ja => tr("language.ja"),
            AppLanguage::Ko => tr("language.ko"),
            AppLanguage::Fr => tr("language.fr"),
            AppLanguage::Es => tr("language.es"),
        };
        if localized.as_str() == self.picker_name().as_str() { SharedString::default() } else { localized }
    }
}

static ACTIVE_LANGUAGE: AtomicU8 = AtomicU8::new(0);

/// Zero-DOM streaming `serde::de::DeserializeSeed` flattener that parses nested locale JSON
/// directly into a flat `HashMap<String, String>` without allocating a `serde_json::Value` tree.
struct FlatCatalogSeed<'a> {
    prefix: &'a mut String,
    out: &'a mut HashMap<String, String>,
}

impl<'de> serde::de::DeserializeSeed<'de> for FlatCatalogSeed<'_> {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> serde::de::Visitor<'de> for FlatCatalogSeed<'_> {
    type Value = ();

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a locale catalog object or string value")
    }

    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<(), E> {
        if !self.prefix.is_empty() {
            self.out.insert(self.prefix.clone(), v.to_owned());
        }
        Ok(())
    }

    fn visit_string<E: serde::de::Error>(self, v: String) -> Result<(), E> {
        if !self.prefix.is_empty() {
            self.out.insert(self.prefix.clone(), v);
        }
        Ok(())
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(key) = map.next_key::<std::borrow::Cow<'de, str>>()? {
            let saved_len = self.prefix.len();
            if saved_len > 0 {
                self.prefix.push('.');
            }
            self.prefix.push_str(&key);
            map.next_value_seed(FlatCatalogSeed { prefix: self.prefix, out: self.out })?;
            self.prefix.truncate(saved_len);
        }
        Ok(())
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<(), E> {
        Ok(())
    }

    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<(), E> {
        Ok(())
    }

    fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<(), E> {
        Ok(())
    }

    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<(), E> {
        Ok(())
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
        Ok(())
    }
}

fn parse_catalog(json: &str) -> HashMap<String, String> {
    let mut flat = HashMap::with_capacity(4_500);
    let mut prefix = String::with_capacity(64);
    let mut de = serde_json::Deserializer::from_str(json);
    serde::de::DeserializeSeed::deserialize(FlatCatalogSeed { prefix: &mut prefix, out: &mut flat }, &mut de)
        .expect("bundled locale catalog must be valid JSON");
    flat
}

pub(super) fn en_catalog() -> &'static HashMap<String, String> {
    static EN: OnceLock<HashMap<String, String>> = OnceLock::new();
    EN.get_or_init(|| parse_catalog(EN_JSON))
}

fn catalog_for_tag(tag: &str) -> &'static HashMap<String, String> {
    static ZH_HANS: OnceLock<HashMap<String, String>> = OnceLock::new();
    static ZH_HANT: OnceLock<HashMap<String, String>> = OnceLock::new();
    static JA: OnceLock<HashMap<String, String>> = OnceLock::new();
    static KO: OnceLock<HashMap<String, String>> = OnceLock::new();
    static FR: OnceLock<HashMap<String, String>> = OnceLock::new();
    static ES: OnceLock<HashMap<String, String>> = OnceLock::new();
    match tag {
        "zh-Hans" => ZH_HANS.get_or_init(|| parse_catalog(ZH_HANS_JSON)),
        "zh-Hant" => ZH_HANT.get_or_init(|| parse_catalog(ZH_HANT_JSON)),
        "ja" => JA.get_or_init(|| parse_catalog(JA_JSON)),
        "ko" => KO.get_or_init(|| parse_catalog(KO_JSON)),
        "fr" => FR.get_or_init(|| parse_catalog(FR_JSON)),
        "es" => ES.get_or_init(|| parse_catalog(ES_JSON)),
        _ => en_catalog(),
    }
}

fn resolve_supported_tag(tag: &str) -> Option<&'static str> {
    let lower = tag.trim().replace('_', "-").to_ascii_lowercase();
    if lower == "en" || lower.starts_with("en-") {
        Some("en")
    } else if lower == "zh-hant"
        || lower.starts_with("zh-hant-")
        || lower == "zh-tw"
        || lower.starts_with("zh-tw-")
        || lower == "zh-hk"
        || lower.starts_with("zh-hk-")
        || lower == "zh-mo"
        || lower.starts_with("zh-mo-")
    {
        Some("zh-Hant")
    } else if lower == "zh" || lower.starts_with("zh-") {
        Some("zh-Hans")
    } else if lower == "ja" || lower.starts_with("ja-") {
        Some("ja")
    } else if lower == "ko" || lower.starts_with("ko-") {
        Some("ko")
    } else if lower == "fr" || lower.starts_with("fr-") {
        Some("fr")
    } else if lower == "es" || lower.starts_with("es-") {
        Some("es")
    } else {
        None
    }
}

fn active_tag_from_u8(v: u8) -> &'static str {
    match v {
        2 => "zh-Hans",
        3 => "zh-Hant",
        4 => "ja",
        5 => "ko",
        6 => "fr",
        7 => "es",
        _ => "en",
    }
}

fn locale_entries_for_tag(tag: &'static str) -> HashMap<String, HashMap<String, String>> {
    let mut map = HashMap::new();
    match tag {
        "zh-Hans" => {
            let zh = catalog_for_tag("zh-Hans");
            map.insert("zh-Hans".to_owned(), zh.clone());
            map.insert("zh".to_owned(), zh.clone());
        }
        "zh-Hant" => {
            let zh = catalog_for_tag("zh-Hant");
            map.insert("zh-Hant".to_owned(), zh.clone());
            map.insert("zh-TW".to_owned(), zh.clone());
            map.insert("zh-HK".to_owned(), zh.clone());
            map.insert("zh-MO".to_owned(), zh.clone());
        }
        other => {
            map.insert(other.to_owned(), catalog_for_tag(other).clone());
        }
    }
    map
}

fn startup_locale_map(active_tag: &'static str) -> HashMap<String, HashMap<String, String>> {
    let mut map = HashMap::with_capacity(if active_tag == "en" { 1 } else { 5 });
    map.insert("en".to_owned(), en_catalog().clone());
    if active_tag != "en" {
        map.extend(locale_entries_for_tag(active_tag));
    }
    map
}

fn bundled_map() -> HashMap<String, HashMap<String, String>> {
    let mut map = HashMap::with_capacity(11);
    map.insert("en".to_owned(), en_catalog().clone());
    let zh_hans = catalog_for_tag("zh-Hans");
    map.insert("zh-Hans".to_owned(), zh_hans.clone());
    map.insert("zh".to_owned(), zh_hans.clone());
    let zh_hant = catalog_for_tag("zh-Hant");
    map.insert("zh-Hant".to_owned(), zh_hant.clone());
    map.insert("zh-TW".to_owned(), zh_hant.clone());
    map.insert("zh-HK".to_owned(), zh_hant.clone());
    map.insert("zh-MO".to_owned(), zh_hant.clone());
    map.insert("ja".to_owned(), catalog_for_tag("ja").clone());
    map.insert("ko".to_owned(), catalog_for_tag("ko").clone());
    map.insert("fr".to_owned(), catalog_for_tag("fr").clone());
    map.insert("es".to_owned(), catalog_for_tag("es").clone());
    map
}

fn bundled() -> &'static Translations {
    static BUNDLED: OnceLock<Translations> = OnceLock::new();
    BUNDLED.get_or_init(|| Translations::from_map(bundled_map()))
}

/// Icebow's cold-startup translations for `Root::translations(...)`: parses ONLY English (+ the
/// explicit active language, if different), while other locales load lazily on demand.
pub fn startup_translations() -> Translations {
    let active = active_tag_from_u8(ACTIVE_LANGUAGE.load(Ordering::Relaxed));
    Translations::from_map(startup_locale_map(active))
}

/// Full bundled translations across all supported locales (lazily cached via `OnceLock`).
pub fn translations() -> Translations {
    bundled().clone()
}

/// Ensures Icebow's translations are registered in the active NSH surface even when launched
/// without `Root::translations(...)` (for example in headless tests or packaged shells).
pub(crate) fn ensure_registered() {
    if try_global::<Translations>().is_some() {
        if available_locales().is_empty() {
            let active = active_tag_from_u8(ACTIVE_LANGUAGE.load(Ordering::Relaxed));
            add_translations(startup_locale_map(active));
        }
        ensure_locale_loaded(active_reactive_tag());
    }
}

fn ensure_locale_loaded(tag: &'static str) {
    if tag == "en" || try_global::<Translations>().is_none() {
        return;
    }
    let avail = available_locales();
    if !avail.iter().any(|existing| existing == tag) {
        add_translations(locale_entries_for_tag(tag));
    }
}

/// Applies the chosen language preference to the active NSH surface and, unless running in an
/// isolated headless bench, updates the process-wide non-reactive fallback.
pub(crate) fn apply_language(language: AppLanguage, isolated: bool) {
    if !isolated {
        ACTIVE_LANGUAGE.store(language as u8, Ordering::Relaxed);
    }
    if try_global::<Translations>().is_some() {
        if let Some(tag) = language.locale().and_then(|l| resolve_supported_tag(l.as_str())) {
            ensure_locale_loaded(tag);
        }
        set_locale(language.locale());
        if language == AppLanguage::System {
            ensure_locale_loaded(untracked(active_reactive_tag));
        }
    }
}

fn active_reactive_tag() -> &'static str {
    if try_global::<Translations>().is_some() {
        let langs = locale_settings().languages;
        let env_locale = locale();
        for lang in langs.iter() {
            if let Some(supported) = resolve_supported_tag(lang.as_str()) {
                return supported;
            }
        }
        if !env_locale.as_str().is_empty()
            && let Some(supported) = resolve_supported_tag(env_locale.as_str())
        {
            return supported;
        }
        return "en";
    }
    active_tag_from_u8(ACTIVE_LANGUAGE.load(Ordering::Relaxed))
}

fn format_args(template: &str, args: &[(&str, String)]) -> String {
    if args.is_empty() || !template.contains("%{") {
        return template.to_owned();
    }
    let mut out = template.to_owned();
    for (name, value) in args {
        let needle = format!("%{{{name}}}");
        if out.contains(&needle) {
            out = out.replace(&needle, value);
        }
    }
    out
}

/// Active BCP 47 locale tag currently resolved for UI text.
pub(crate) fn active_locale_tag() -> String {
    active_reactive_tag().to_owned()
}

fn lookup_catalog(tag: &str, key: &str) -> Option<&'static str> {
    catalog_for_tag(tag).get(key).or_else(|| en_catalog().get(key)).map(String::as_str)
}

fn translate_internal(key: &str, args: &[(&str, String)]) -> String {
    let tag = active_reactive_tag();
    let template = lookup_catalog(tag, key).unwrap_or(key);
    format_args(template, args)
}

/// Translates `key` in the active locale. Reading this inside a reactive binding subscribes to
/// locale and translation updates.
pub(crate) fn tr(key: &str) -> SharedString {
    SharedString::from(translate_internal(key, &[]))
}

/// Translates `key` in the active locale, returning an owned `String`.
pub(crate) fn tr_string(key: &str) -> String {
    translate_internal(key, &[])
}

/// Translates `key` with `%{name}` placeholder replacements.
pub(crate) fn tr_args(key: &str, args: &[(&str, &dyn Display)]) -> SharedString {
    let owned: Vec<(&str, String)> = args.iter().map(|(k, v)| (*k, v.to_string())).collect();
    SharedString::from(translate_internal(key, &owned))
}

/// Translates `key` with `%{name}` placeholder replacements, returning an owned `String`.
#[allow(dead_code)]
pub(crate) fn tr_args_string(key: &str, args: &[(&str, &dyn Display)]) -> String {
    let owned: Vec<(&str, String)> = args.iter().map(|(k, v)| (*k, v.to_string())).collect();
    translate_internal(key, &owned)
}

/// Translates a counted phrase using `one_key` when `count == 1` and `other_key` otherwise,
/// passing `count` as `%{count}`.
#[allow(dead_code)]
pub(crate) fn tr_count(one_key: &str, other_key: &str, count: usize) -> SharedString {
    let key = if count == 1 { one_key } else { other_key };
    tr_args(key, &[("count", &count)])
}

/// Translates a platform device noun returned by `crate::host::this_device()`.
pub(crate) fn tr_device(device: &str) -> SharedString {
    match device {
        "phone" => tr("device.phone"),
        "tablet" => tr("device.tablet"),
        "computer" => tr("device.computer"),
        other => SharedString::from(other.to_owned()),
    }
}

/// Translates `key_or_literal` if it exists in the translation catalog, otherwise returns it
/// unchanged. Useful for shared UI descriptors that accept either a translation key or a literal.
pub(crate) fn tr_or_literal(key_or_literal: &str) -> SharedString {
    let tag = active_reactive_tag();
    match lookup_catalog(tag, key_or_literal) {
        Some(found) => SharedString::from(found),
        None => SharedString::from(key_or_literal.to_owned()),
    }
}

/// Reactive translation key that implements [`IntoReactive<SharedString>`] and
/// [`IntoReactive<String>`] so components can pass `Tr("some.key")` directly without closures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Tr(pub &'static str);

impl Tr {
    #[allow(dead_code)]
    pub(crate) fn get(self) -> SharedString {
        tr(self.0)
    }
}

impl IntoReactive<SharedString> for Tr {
    fn into_reactive(self) -> Reactive<SharedString> {
        let key = self.0;
        Reactive::Bound(Rc::new(move || tr(key)))
    }
}

impl IntoReactive<String> for Tr {
    fn into_reactive(self) -> Reactive<String> {
        let key = self.0;
        Reactive::Bound(Rc::new(move || tr_string(key)))
    }
}

/// Reactive `SharedString` closure for `label`, `button`, `setting`, `group_of`, `PageBar`, etc.
pub(crate) fn l(key: &'static str) -> impl Fn() -> SharedString + Copy + 'static {
    move || tr(key)
}

/// Reactive `String` closure for inputs' `placeholder(...)` and similar `String` properties.
#[allow(dead_code)]
pub(crate) fn ls(key: &'static str) -> impl Fn() -> String + Copy + 'static {
    move || tr_string(key)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn extract_placeholders(text: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let mut rest = text;
        while let Some(start) = rest.find("%{") {
            let after = &rest[start + 2..];
            if let Some(end) = after.find('}') {
                out.insert(after[..end].to_owned());
                rest = &after[end + 1..];
            } else {
                break;
            }
        }
        out
    }

    #[test]
    fn all_locale_catalogs_have_complete_key_and_placeholder_parity_with_english() {
        let en = parse_catalog(EN_JSON);
        assert!(!en.is_empty(), "English catalog must not be empty");
        let en_keys: BTreeSet<&String> = en.keys().collect();

        let others = [
            ("zh-Hans", ZH_HANS_JSON),
            ("zh-Hant", ZH_HANT_JSON),
            ("ja", JA_JSON),
            ("ko", KO_JSON),
            ("fr", FR_JSON),
            ("es", ES_JSON),
        ];

        for (tag, raw) in others {
            let catalog = parse_catalog(raw);
            let keys: BTreeSet<&String> = catalog.keys().collect();
            let missing: Vec<_> = en_keys.difference(&keys).copied().collect();
            let extra: Vec<_> = keys.difference(&en_keys).copied().collect();
            assert!(missing.is_empty(), "{tag} is missing keys: {missing:?}");
            assert!(extra.is_empty(), "{tag} has unknown extra keys: {extra:?}");
            for (k, en_val) in &en {
                let loc_val = &catalog[k];
                assert!(!loc_val.trim().is_empty(), "{tag}.{k} must not be empty");
                assert_eq!(
                    extract_placeholders(en_val),
                    extract_placeholders(loc_val),
                    "placeholder mismatch for {tag}.{k}: en={en_val:?} vs {tag}={loc_val:?}"
                );
            }
        }
    }

    /// The keys written out in `source` where it asks for words.
    fn keys_asked_for(source: &str) -> Vec<&str> {
        const ASKS: [&str; 7] = ["tr", "tr_string", "tr_args", "tr_args_string", "tr_count", "l", "ls"];
        let mut keys = Vec::new();
        for (at, _) in source.match_indices('(') {
            let name = source[..at].rsplit(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or_default();
            if !ASKS.contains(&name) {
                continue;
            }
            // `tr_count` takes two: for one, and for more.
            let mut rest = source[at + 1..].trim_start();
            while let Some((key, after)) = rest.strip_prefix('"').and_then(|rest| rest.split_once('"')) {
                keys.push(key);
                rest = after.trim_start().trim_start_matches(',').trim_start();
            }
        }
        keys
    }

    #[test]
    fn every_word_the_app_asks_for_is_there() {
        let sample = r#"attr("no") + tr("common.open") + tr_count("confirm.stop_hosting_title_one", "confirm.stop_hosting_title_many", n) + tr(key)"#;
        let found = ["common.open", "confirm.stop_hosting_title_one", "confirm.stop_hosting_title_many"];
        assert_eq!(keys_asked_for(sample), found);
        let en = parse_catalog(EN_JSON);
        let mut folders = vec![std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
        let (mut asked, mut missing) = (0, Vec::new());
        while let Some(folder) = folders.pop() {
            for path in std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()) {
                if path.is_dir() {
                    folders.push(path);
                } else if path.extension().is_some_and(|kind| kind == "rs") {
                    let source = std::fs::read_to_string(&path).unwrap();
                    let keys = keys_asked_for(&source);
                    asked += keys.len();
                    let unknown = keys.into_iter().filter(|key| !en.contains_key(*key));
                    missing.extend(unknown.map(|key| format!("{key} in {}", path.display())));
                }
            }
        }
        assert!(asked > 1000, "only {asked} found");
        assert!(missing.is_empty(), "words asked for that no locale has: {missing:#?}");
    }

    #[test]
    fn regional_and_script_tags_resolve_to_expected_translations() {
        let dict = translations();
        assert_eq!(dict.translate("en-US", "language.system", &[]), "System");
        assert_eq!(dict.translate("zh-Hans-CN", "language.system", &[]), "跟随系统");
        assert_eq!(dict.translate("zh-CN", "language.system", &[]), "跟随系统");
        assert_eq!(dict.translate("zh-SG", "language.system", &[]), "跟随系统");
        assert_eq!(dict.translate("zh", "language.system", &[]), "跟随系统");
        assert_eq!(dict.translate("zh-Hant-TW", "language.system", &[]), "跟隨系統");
        assert_eq!(dict.translate("zh-TW", "language.system", &[]), "跟隨系統");
        assert_eq!(dict.translate("zh-HK", "language.system", &[]), "跟隨系統");
        assert_eq!(dict.translate("zh-MO", "language.system", &[]), "跟隨系統");
        assert_eq!(dict.translate("ja-JP", "language.system", &[]), "システム");
        assert_eq!(dict.translate("ko-KR", "language.system", &[]), "시스템");
        assert_eq!(dict.translate("fr-CA", "language.system", &[]), "Système");
        assert_eq!(dict.translate("es-419", "language.system", &[]), "Sistema");
        assert_eq!(dict.translate("de-DE", "language.system", &[]), "System");
    }

    #[test]
    fn app_language_round_trips_and_accepts_aliases() {
        for lang in AppLanguage::ALL {
            assert_eq!(AppLanguage::from_key(lang.key()), Some(lang));
        }
        assert_eq!(AppLanguage::from_key("zh_CN"), Some(AppLanguage::ZhHans));
        assert_eq!(AppLanguage::from_key("zh-TW"), Some(AppLanguage::ZhHant));
        assert_eq!(AppLanguage::from_key("ja_JP"), Some(AppLanguage::Ja));
        assert_eq!(AppLanguage::from_key("ko_KR"), Some(AppLanguage::Ko));
        assert_eq!(AppLanguage::from_key("fr-FR"), Some(AppLanguage::Fr));
        assert_eq!(AppLanguage::from_key("es-MX"), Some(AppLanguage::Es));
        assert_eq!(AppLanguage::from_key("unknown"), None);
    }

    #[test]
    fn switching_language_updates_settings_controls_live_across_all_locales() {
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        use crate::ui::{Pick, PickStyle, SegmentedStyle, Type, label, pick, segmented, setting};

        #[component]
        fn LanguageBench() -> impl IntoElement {
            let body = || {
                let lang = signal(AppLanguage::En);
                let theme_mode = signal("system");
                let choices = move || {
                    AppLanguage::ALL
                        .into_iter()
                        .map(|l| Pick { key: l.key().into(), name: l.picker_name(), about: l.picker_about() })
                        .collect::<Vec<_>>()
                };
                let choose = move |key: &SharedString| {
                    if let Some(next) = AppLanguage::from_key(key) {
                        lang.set(next);
                        set_locale(next.locale());
                    }
                };
                let looks = vec![
                    ("system", None, Tr("settings.appearance.theme.system")),
                    ("light", None, Tr("settings.appearance.theme.light")),
                    ("dark", None, Tr("settings.appearance.theme.dark")),
                ];
                view()
                    .flex_1()
                    .p_4()
                    .gap_3()
                    .child(label(Tr("settings.title"), Type::Head))
                    .child(setting(
                        Tr("settings.general.language.title"),
                        "",
                        pick(
                            PickStyle::Standard,
                            l("settings.general.language.title"),
                            choices,
                            move || SharedString::from(lang.get().key()),
                            || false,
                            choose,
                        ),
                        false,
                    ))
                    .child(segmented(
                        "Theme",
                        SegmentedStyle::Standard,
                        looks,
                        move || theme_mode.get(),
                        move |m| theme_mode.set(m),
                    ))
            };
            nsh_core::element::desktop::window().id("main").open(true).content(body)
        }

        let mut config = EngineConfig::new(Root::of::<LanguageBench>().translations(translations()));
        config.environment.os = nsh_core::platform::Os::MacOs;
        config.viewport = nsh_core::Size::new(Points(800.0), Points(640.0));
        let mut app = Headless::start(config).expect("start headless i18n bench");

        app.wait_for("Settings").expect("initial English title");
        app.wait_for("Language").expect("initial English language row");
        app.wait_for("Light").expect("initial English segmented control");

        let cases = [
            ("Language: English", "简体中文", "设置", "浅色"),
            ("语言: 简体中文", "繁體中文", "設定", "淺色"),
            ("語言: 繁體中文", "日本語", "設定", "ライト"),
            ("言語: 日本語", "한국어", "설정", "라이트"),
            ("언어: 한국어", "Français", "Réglages", "Clair"),
            ("Langue: Français", "Español", "Ajustes", "Claro"),
        ];

        for (trigger_label, option_label, expected_title, expected_light) in cases {
            app.press(&format!("label:{trigger_label} >> nth=0"))
                .unwrap_or_else(|e| panic!("open picker {trigger_label}: {e}"));
            app.wait_for(option_label).unwrap_or_else(|e| panic!("option {option_label}: {e}"));
            app.press(&format!("{option_label} >> nth=0")).unwrap_or_else(|e| panic!("pick {option_label}: {e}"));
            app.wait_for(expected_title).unwrap_or_else(|e| panic!("title {expected_title}: {e}"));
            app.wait_for(expected_light).unwrap_or_else(|e| panic!("segment {expected_light}: {e}"));
        }
    }

    #[test]
    fn device_nouns_and_host_sentences_translate_cleanly_in_every_locale() {
        let dict = bundled();
        for lang in AppLanguage::ALL.iter().copied().filter(|l| *l != AppLanguage::System) {
            let tag = lang.key();
            let phone = dict.translate(tag, "device.phone", &[]);
            let tablet = dict.translate(tag, "device.tablet", &[]);
            let computer = dict.translate(tag, "device.computer", &[]);
            assert!(!phone.is_empty(), "{tag}: device.phone empty");
            assert!(!tablet.is_empty(), "{tag}: device.tablet empty");
            assert!(!computer.is_empty(), "{tag}: device.computer empty");
            if lang != AppLanguage::En {
                assert_ne!(phone, "phone", "{tag}: device.phone left in English");
                assert_ne!(computer, "computer", "{tag}: device.computer left in English");
            }

            let hint = dict.translate(tag, "settings.paired.add_help_scan", &[("device", phone.clone())]);
            if lang == AppLanguage::ZhHans {
                assert!(!hint.contains("phone"), "zh-Hans paired hint leaked English device noun: {hint}");
            }

            let this_host = dict.translate(tag, "common.this_computer", &[]);
            let enable = dict.translate(tag, "settings.agents.enable_on_host", &[("host", this_host.clone())]);
            let route = dict.translate(tag, "settings.agents.route_auto_host", &[("host", this_host)]);
            if lang != AppLanguage::En {
                assert!(!enable.contains("Enable on "), "{tag}: half-translated enable_on_host: {enable}");
                assert!(!route.contains("Automatic routing on "), "{tag}: half-translated route_auto_host: {route}");
            }
        }
    }

    #[test]
    fn fold_accessibility_label_and_tray_labels_follow_active_locale() {
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        use crate::presence::TrayLabels;

        #[component]
        fn FoldTrayBench() -> impl IntoElement {
            let body = || {
                view()
                    .flex_1()
                    .p_4()
                    .gap_2()
                    .child(crate::ui::fold("sessions.group.settled", || 2, || true, || {}, view()))
                    .child(text(move || {
                        SharedString::from(TrayLabels::current(icebow_proto::KeepAwake::WhileBusy, false).open_icebow)
                    }))
                    .child(
                        nsh_base::button()
                            .accessibility_label("switch-zh")
                            .on_press(|| set_locale(AppLanguage::ZhHans.locale()))
                            .child(text("switch-zh")),
                    )
                    .child(
                        nsh_base::button()
                            .accessibility_label("switch-ja")
                            .on_press(|| set_locale(AppLanguage::Ja.locale()))
                            .child(text("switch-ja")),
                    )
            };
            nsh_core::element::desktop::window().id("main").open(true).content(body)
        }

        let mut config = EngineConfig::new(Root::of::<FoldTrayBench>().translations(translations()));
        config.environment.os = nsh_core::platform::Os::MacOs;
        config.viewport = nsh_core::Size::new(Points(640.0), Points(480.0));
        let mut app = Headless::start(config).expect("start headless fold/tray i18n bench");

        app.wait_for("label:Settled: 2, shown").expect("English fold accessibility label");
        app.wait_for("Open Icebow").expect("English tray label");

        app.press("label:switch-zh >> nth=0").expect("switch to zh-Hans");
        app.wait_for("label:已完结: 2, shown").expect("zh-Hans fold accessibility label");
        app.wait_for("打开 Icebow").expect("zh-Hans tray label");

        app.press("label:switch-ja >> nth=0").expect("switch to ja");
        app.wait_for("label:処理済み: 2, shown").expect("ja fold accessibility label");
        app.wait_for("Icebow を開く").expect("ja tray label");
    }

    #[test]
    fn system_language_prefers_ui_languages_over_formatting_locale_with_startup_translations() {
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn SystemLocaleBench() -> impl IntoElement {
            let body = || {
                view()
                    .flex_1()
                    .p_4()
                    .gap_2()
                    .child(text(move || format!("tag:{}:{}", active_locale_tag(), tr("sessions.group.settled"))))
                    .child(
                        nsh_base::button()
                            .test_id("set-en")
                            .on_press(|| apply_language(AppLanguage::En, true))
                            .child(text("set-en")),
                    )
                    .child(
                        nsh_base::button()
                            .test_id("set-system")
                            .on_press(|| apply_language(AppLanguage::System, true))
                            .child(text("set-system")),
                    )
            };
            nsh_core::element::desktop::window().id("main").open(true).content(body)
        }

        // Regional formatting locale is English (`en-US`), while preferred UI languages put Japanese first.
        let mut config = EngineConfig::new(Root::of::<SystemLocaleBench>().translations(startup_translations()));
        config.environment.os = nsh_core::platform::Os::MacOs;
        config.environment.locale = Locale::parse("en-US").expect("parse en-US");
        config.environment.locale_settings.languages =
            nsh_core::platform::Languages::parse(["ja-JP", "en-US"]).expect("parse preferred languages");
        config.viewport = nsh_core::Size::new(Points(480.0), Points(320.0));
        let mut app = Headless::start(config).expect("start headless system-locale bench");

        // Must resolve Japanese from preferred UI languages, NOT English from formatting locale.
        app.wait_for("text:tag:ja:処理済み").expect("startup prefers ja-JP UI language over en-US format");

        // Switching explicitly to English overrides preferred UI languages.
        app.press("id:set-en").expect("switch to English");
        app.wait_for("text:tag:en:Settled").expect("explicit English override");

        // Switching back to System restores Japanese preferred UI language cleanly.
        app.press("id:set-system").expect("switch back to System");
        app.wait_for("text:tag:ja:処理済み").expect("returning to System restores ja-JP UI language");
    }

    #[test]
    #[ignore]
    fn bench_i18n_cold_load() {
        let runs = 10_usize;

        let en_start = std::time::Instant::now();
        let mut en_entries = 0_usize;
        for _ in 0..runs {
            en_entries += parse_catalog(EN_JSON).len();
        }
        let en_elapsed = en_start.elapsed();

        let non_en_start = std::time::Instant::now();
        let mut non_en_entries = 0_usize;
        for _ in 0..runs {
            // Non-English cold startup parses English fallback + the single active locale (e.g. ja).
            non_en_entries += parse_catalog(EN_JSON).len();
            non_en_entries += parse_catalog(JA_JSON).len();
        }
        let non_en_elapsed = non_en_start.elapsed();

        let all_start = std::time::Instant::now();
        let mut all_entries = 0_usize;
        for _ in 0..runs {
            for json in [EN_JSON, ZH_HANS_JSON, ZH_HANT_JSON, JA_JSON, KO_JSON, FR_JSON, ES_JSON] {
                all_entries += parse_catalog(json).len();
            }
        }
        let all_elapsed = all_start.elapsed();

        eprintln!(
            "BENCH i18n_cold_load: en_only={:?} ({:?}/load, entries={en_entries}) | \
             en_plus_ja={:?} ({:?}/load, entries={non_en_entries}) | \
             all_7_locales={:?} ({:?}/load, entries={all_entries})",
            en_elapsed,
            en_elapsed / runs as u32,
            non_en_elapsed,
            non_en_elapsed / runs as u32,
            all_elapsed,
            all_elapsed / runs as u32,
        );
    }
}
