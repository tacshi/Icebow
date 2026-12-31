//! CoreText font enumeration shared by macOS and iOS.

use std::{collections::HashMap, ptr::NonNull};

use objc2_core_foundation::{CFBoolean, CFDictionary, CFIndex, CFNumber, CFRetained, CFString, CFType, CGSize, Type};
use objc2_core_text::{
    CTFont, CTFontCollection, CTFontDescriptor, CTFontOrientation, CTFontStylisticClass, CTFontSymbolicTraits,
    CTFontTableOptions, kCTFontCollectionRemoveDuplicatesOption, kCTFontFamilyNameAttribute, kCTFontFamilyNameKey,
    kCTFontSymbolicTrait, kCTFontTableMATH, kCTFontTraitsAttribute, kCTFontWeightTrait,
};

use super::{Installed, MONO_SAMPLE, advances_are_mono, is_cjk, is_latin};

pub(super) fn installed() -> Vec<Installed> {
    let options = CFDictionary::<CFString, CFType>::from_slices(
        // SAFETY: immutable CoreText constant.
        &[unsafe { kCTFontCollectionRemoveDuplicatesOption }],
        &[CFBoolean::new(true).as_ref()],
    );
    // SAFETY: options dictionary matches CoreText's documented key/value types.
    let collection = unsafe { CTFontCollection::from_available_fonts(Some(options.as_opaque())) };
    // SAFETY: live collection.
    let Some(descriptors) = (unsafe { collection.matching_font_descriptors() }) else {
        return Vec::new();
    };

    // Group faces by family first so we inspect one face per family, picking the face
    // closest to regular upright (matching NSH's weight-400 lookup) and skipping symbol,
    // color-emoji and vertical faces before they can shadow a regular face (e.g. ornaments).
    let mut best: HashMap<String, (u32, CTFontSymbolicTraits, CFRetained<CTFontDescriptor>)> = HashMap::new();
    for i in 0..descriptors.count() {
        // SAFETY: index within bounds of the array of CTFontDescriptors.
        let ptr = unsafe { descriptors.value_at_index(i) };
        if ptr.is_null() {
            continue;
        }
        // SAFETY: each element of `matching_font_descriptors` is a valid CTFontDescriptor.
        let desc = unsafe { &*ptr.cast::<CTFontDescriptor>() };
        let Some(family) = descriptor_family(desc) else {
            continue;
        };
        if family.is_empty() || family.starts_with('.') {
            continue;
        }
        let (symbolic, weight) = descriptor_traits(desc);
        if is_excluded_traits(symbolic) {
            continue;
        }
        let score = face_score(symbolic, weight);
        let key = family.to_ascii_lowercase();
        if best.get(&key).is_none_or(|(best_score, _, _)| score < *best_score) {
            best.insert(key, (score, symbolic, desc.retain()));
        }
    }

    let mut out = Vec::with_capacity(best.len());
    for (_, traits, desc) in best.into_values() {
        if let Some(entry) = inspect_family(&desc, traits) {
            out.push(entry);
        }
    }
    out
}

fn is_excluded_traits(traits: CTFontSymbolicTraits) -> bool {
    traits.contains(CTFontSymbolicTraits::TraitColorGlyphs)
        || traits.contains(CTFontSymbolicTraits::TraitVertical)
        || (traits.0 & CTFontSymbolicTraits::TraitClassMask.0) == CTFontStylisticClass::ClassSymbolic.0
}

fn descriptor_family(desc: &CTFontDescriptor) -> Option<String> {
    // SAFETY: live descriptor and immutable CoreText attribute constant.
    unsafe { desc.attribute(kCTFontFamilyNameAttribute) }
        .and_then(|value| value.downcast::<CFString>().ok())
        .map(|s| s.to_string())
}

fn descriptor_traits(desc: &CTFontDescriptor) -> (CTFontSymbolicTraits, f64) {
    // SAFETY: live descriptor and immutable CoreText attribute constant.
    let traits =
        unsafe { desc.attribute(kCTFontTraitsAttribute) }.and_then(|value| value.downcast::<CFDictionary>().ok());
    let Some(traits) = traits else {
        return (CTFontSymbolicTraits::empty(), 0.0);
    };
    // SAFETY: `kCTFontTraitsAttribute` is a dictionary with CFString keys and CFType values.
    let traits: &CFDictionary<CFString, CFType> = unsafe { traits.cast_unchecked() };
    // SAFETY: immutable CoreText trait keys; traits dict is immutable.
    let symbolic = unsafe { traits.get_unchecked(kCTFontSymbolicTrait) }
        .and_then(|v| v.downcast_ref::<CFNumber>())
        .and_then(CFNumber::as_i64)
        .map_or(CTFontSymbolicTraits::empty(), |bits| CTFontSymbolicTraits::from_bits_retain(bits as u32));
    // SAFETY: as above.
    let weight = unsafe { traits.get_unchecked(kCTFontWeightTrait) }
        .and_then(|v| v.downcast_ref::<CFNumber>())
        .and_then(CFNumber::as_f64)
        .filter(|w| w.is_finite())
        .unwrap_or(0.0);
    (symbolic, weight)
}

/// Lower scores prefer upright, normal-width faces nearest regular weight (0.0).
fn face_score(symbolic: CTFontSymbolicTraits, weight: f64) -> u32 {
    let mut score = (weight.abs() * 1000.0).min(1000.0) as u32;
    if symbolic.contains(CTFontSymbolicTraits::TraitItalic) {
        score += 100_000;
    }
    if symbolic.intersects(CTFontSymbolicTraits::TraitCondensed | CTFontSymbolicTraits::TraitExpanded) {
        score += 10_000;
    }
    score
}

fn inspect_family(desc: &CTFontDescriptor, desc_traits: CTFontSymbolicTraits) -> Option<Installed> {
    // SAFETY: valid descriptor; null matrix uses identity.
    let font = unsafe { CTFont::with_font_descriptor(desc, 16.0, std::ptr::null()) };
    // SAFETY: valid font.
    let family = unsafe { font.family_name() }.to_string();
    if family.is_empty() || family.starts_with('.') {
        return None;
    }

    // SAFETY: valid font.
    let traits = unsafe { font.symbolic_traits() };
    if is_excluded_traits(traits) {
        return None;
    }

    // SAFETY: valid font.
    let charset = unsafe { font.character_set() };
    let has = |ch: char| charset.is_long_character_member(ch as u32);
    let latin = is_latin(has);
    let cjk = is_cjk(has);
    if !latin && !cjk {
        return None;
    }
    // OpenType MATH fonts (e.g. STIX Two Math) carry math typesetting tables, not UI text.
    // Guarded by math-operator coverage so we only inspect raw tables on the few fonts that have them.
    // SAFETY: valid font and table tag constant.
    if has('∫') && has('∀') && unsafe { font.table(kCTFontTableMATH, CTFontTableOptions::NoOptions) }.is_some() {
        return None;
    }

    let mono = latin && is_mono(&font, traits | desc_traits);
    // SAFETY: valid font and immutable CoreText name key; null language out-pointer is allowed.
    let name = unsafe { font.localized_name(kCTFontFamilyNameKey, std::ptr::null_mut()) }
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| family.clone());

    Some(Installed { family, name, latin, cjk, mono })
}

fn is_mono(font: &CTFont, traits: CTFontSymbolicTraits) -> bool {
    let mut chars = [0u16; MONO_SAMPLE.len()];
    for (slot, &ch) in chars.iter_mut().zip(MONO_SAMPLE) {
        *slot = ch as u16;
    }
    let mut glyphs = [0u16; MONO_SAMPLE.len()];
    let count = MONO_SAMPLE.len() as CFIndex;
    // SAFETY: `chars` and `glyphs` both hold `count` valid elements.
    let mapped =
        unsafe { font.glyphs_for_characters(NonNull::from(&mut chars[0]), NonNull::from(&mut glyphs[0]), count) };
    if !mapped || glyphs.contains(&0) {
        return traits.contains(CTFontSymbolicTraits::TraitMonoSpace);
    }
    let mut sizes = [CGSize::ZERO; MONO_SAMPLE.len()];
    // SAFETY: `glyphs` and `sizes` both hold `count` valid elements.
    unsafe {
        font.advances_for_glyphs(
            CTFontOrientation::Horizontal,
            NonNull::from(&mut glyphs[0]),
            sizes.as_mut_ptr(),
            count,
        );
    }
    let advances: [f64; MONO_SAMPLE.len()] = std::array::from_fn(|i| sizes[i].width);
    advances_are_mono(&advances)
}
