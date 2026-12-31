//! DirectWrite font enumeration on Windows.

use windows::{
    Win32::{
        Globalization::{GetUserDefaultLocaleName, GetUserDefaultUILanguage, LCIDToLocaleName},
        Graphics::DirectWrite::{
            DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_WEIGHT_NORMAL, DWRITE_GLYPH_METRICS, DWriteCreateFactory, IDWriteFactory, IDWriteFont,
            IDWriteFont1, IDWriteFont2, IDWriteFontFace, IDWriteFontFamily, IDWriteLocalizedStrings,
        },
    },
    core::{BOOL, HSTRING, Interface},
};

use super::{Installed, MONO_SAMPLE, advances_are_mono, is_cjk, is_latin, locale_candidates};

const MATH_TABLE: u32 = u32::from_le_bytes(*b"MATH");

pub(super) fn installed() -> Vec<Installed> {
    // SAFETY: DirectWrite's shared factory is free-threaded and safe on any thread.
    let Ok(factory) = (unsafe { DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED) }) else {
        return Vec::new();
    };
    let mut collection = None;
    // SAFETY: COM call on a live factory with a local out value.
    if unsafe { factory.GetSystemFontCollection(&mut collection, false) }.is_err() {
        return Vec::new();
    }
    let Some(collection) = collection else {
        return Vec::new();
    };

    let locales = preferred_locales();
    // SAFETY: COM call on a live collection.
    let count = unsafe { collection.GetFontFamilyCount() };
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        // SAFETY: index within `0..count`.
        let Ok(family_obj) = (unsafe { collection.GetFontFamily(i) }) else {
            continue;
        };
        if let Some(entry) = inspect_family(&family_obj, &locales) {
            out.push(entry);
        }
    }
    out
}

fn inspect_family(family_obj: &IDWriteFontFamily, locales: &[HSTRING]) -> Option<Installed> {
    // SAFETY: COM calls on a live family.
    let names = unsafe { family_obj.GetFamilyNames() }.ok()?;
    let family = english_or_first(&names)?;
    if family.is_empty() {
        return None;
    }

    // SAFETY: COM call on a live family matching NSH's `find_matching_font` defaults.
    let font = unsafe {
        family_obj.GetFirstMatchingFont(DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL)
    }
    .ok()?;
    // SAFETY: COM call on a live font.
    if unsafe { font.IsSymbolFont() }.as_bool() {
        return None;
    }
    if font.cast::<IDWriteFont2>().is_ok_and(|font2| unsafe { font2.IsColorFont() }.as_bool()) {
        return None;
    }

    let has = |ch: char| {
        // SAFETY: COM call on a live font.
        unsafe { font.HasCharacter(ch as u32) }.is_ok_and(|b| b.as_bool())
    };
    let latin = is_latin(has);
    let cjk = is_cjk(has);
    if !latin && !cjk {
        return None;
    }

    let may_be_math = has('∫') && has('∀');
    // SAFETY: COM call on a live font.
    let face = (latin || may_be_math).then(|| unsafe { font.CreateFontFace() }.ok()).flatten();
    if may_be_math && face.as_ref().is_some_and(has_math_table) {
        return None;
    }
    let mono = latin && is_mono(&font, face.as_ref());
    let name = localized_name(&names, locales).unwrap_or_else(|| family.clone());
    Some(Installed { family, name, latin, cjk, mono })
}

fn has_math_table(face: &IDWriteFontFace) -> bool {
    let mut data = std::ptr::null_mut();
    let mut size = 0u32;
    let mut context = std::ptr::null_mut();
    let mut exists = BOOL(0);
    // SAFETY: COM call on a live font face with local out values; context is released immediately.
    let ok = unsafe { face.TryGetFontTable(MATH_TABLE, &mut data, &mut size, &mut context, &mut exists).is_ok() };
    if ok && exists.as_bool() {
        // SAFETY: `context` came from `TryGetFontTable` when `exists` is true.
        unsafe { face.ReleaseFontTable(context) };
        true
    } else {
        false
    }
}

fn is_mono(font: &IDWriteFont, face: Option<&IDWriteFontFace>) -> bool {
    if let Some(by_advances) = face.and_then(mono_by_advances) {
        return by_advances;
    }
    font.cast::<IDWriteFont1>().is_ok_and(|font1| unsafe { font1.IsMonospacedFont() }.as_bool())
}

fn mono_by_advances(face: &IDWriteFontFace) -> Option<bool> {
    let codepoints: [u32; MONO_SAMPLE.len()] = std::array::from_fn(|i| MONO_SAMPLE[i] as u32);
    let mut glyphs = [0u16; MONO_SAMPLE.len()];
    let count = MONO_SAMPLE.len() as u32;
    // SAFETY: `codepoints` and `glyphs` hold `count` elements.
    unsafe { face.GetGlyphIndices(codepoints.as_ptr(), count, glyphs.as_mut_ptr()) }.ok()?;
    if glyphs.contains(&0) {
        return None;
    }
    let mut metrics = [DWRITE_GLYPH_METRICS::default(); MONO_SAMPLE.len()];
    // SAFETY: `glyphs` and `metrics` hold `count` elements.
    unsafe { face.GetDesignGlyphMetrics(glyphs.as_ptr(), count, metrics.as_mut_ptr(), false) }.ok()?;
    let advances: [f64; MONO_SAMPLE.len()] = std::array::from_fn(|i| f64::from(metrics[i].advanceWidth));
    Some(advances_are_mono(&advances))
}

fn preferred_locales() -> Vec<HSTRING> {
    let mut tags = Vec::new();
    for raw in [ui_locale_name(), user_locale_name()].into_iter().flatten() {
        for tag in locale_candidates(&raw) {
            if !tags.iter().any(|existing: &String| existing == &tag) {
                tags.push(tag);
            }
        }
    }
    tags.into_iter().map(HSTRING::from).collect()
}

fn ui_locale_name() -> Option<String> {
    let mut buf = [0u16; 85];
    // SAFETY: Win32 calls with a stack buffer of its reported length.
    let len = unsafe {
        let lcid = u32::from(GetUserDefaultUILanguage());
        LCIDToLocaleName(lcid, Some(&mut buf), 0)
    };
    (len > 1).then(|| String::from_utf16_lossy(&buf[..len as usize - 1]))
}

fn user_locale_name() -> Option<String> {
    let mut buf = [0u16; 85];
    // SAFETY: Win32 call with a stack buffer of its reported length.
    let len = unsafe { GetUserDefaultLocaleName(&mut buf) };
    (len > 1).then(|| String::from_utf16_lossy(&buf[..len as usize - 1]))
}

fn english_or_first(strings: &IDWriteLocalizedStrings) -> Option<String> {
    // SAFETY: COM calls on live localized strings.
    unsafe {
        if strings.GetCount() == 0 {
            return None;
        }
        let mut index = 0u32;
        let mut exists = BOOL(0);
        if strings.FindLocaleName(&HSTRING::from("en-us"), &mut index, &mut exists).is_err() || !exists.as_bool() {
            index = 0;
        }
        read_string(strings, index)
    }
}

fn localized_name(strings: &IDWriteLocalizedStrings, locales: &[HSTRING]) -> Option<String> {
    for locale in locales {
        let mut index = 0u32;
        let mut exists = BOOL(0);
        // SAFETY: COM calls on live localized strings.
        let found = unsafe { strings.FindLocaleName(locale, &mut index, &mut exists).is_ok() && exists.as_bool() };
        if found && let Some(name) = read_string(strings, index) {
            return Some(name);
        }
    }
    None
}

fn read_string(strings: &IDWriteLocalizedStrings, index: u32) -> Option<String> {
    // SAFETY: COM calls on live localized strings with a buffer sized to `len + 1`.
    unsafe {
        let len = strings.GetStringLength(index).ok()? as usize;
        if len == 0 {
            return None;
        }
        let mut buf = vec![0u16; len + 1];
        strings.GetString(index, &mut buf).ok()?;
        Some(String::from_utf16_lossy(&buf[..len]))
    }
}
