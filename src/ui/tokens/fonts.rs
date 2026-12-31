//! Composing the theme's `font-sans`, `font-display` and `font-mono` stacks from the person's
//! chosen Latin, CJK and fixed-width families.

use nsh_base::Theme;

use crate::prefs::{Fonts, LatinFont, clean_family};

/// `theme` with its `font-sans`, `font-display` and `font-mono` stacks composed from `chosen`.
/// With nothing chosen, every stack stays exactly as `theme` has it.
pub(super) fn applied(mut theme: Theme, chosen: &Fonts) -> Theme {
    let cjk = chosen.cjk.as_deref().and_then(clean_family);
    let (sans_lead, sans_cjk) = match &chosen.latin {
        LatinFont::Own => (None, cjk.as_deref()),
        LatinFont::SameAsCjk => (cjk.clone(), None),
        LatinFont::Family(family) => (clean_family(family), cjk.as_deref()),
    };
    let sans_lead_str = sans_lead.as_deref();
    let sans_cjk = sans_cjk.filter(|name| Some(*name) != sans_lead_str);
    for token in ["font-sans", "font-display"] {
        let base = theme.font(token);
        if let Some(stack) = compose(base.as_deref().unwrap_or(""), sans_lead_str, sans_cjk) {
            theme.set_font(token, stack);
        }
    }

    let mono_lead = chosen.mono.as_deref().and_then(clean_family);
    let mono_lead_str = mono_lead.as_deref();
    let mono_cjk = cjk.as_deref().filter(|name| Some(*name) != mono_lead_str);
    let base_mono = theme.font("font-mono");
    if let Some(stack) = compose(base_mono.as_deref().unwrap_or(""), mono_lead_str, mono_cjk) {
        theme.set_font("font-mono", stack);
    }

    theme
}

/// Inserts `lead` before `base`'s first family and `cjk` right after it, leaving `base` untouched
/// when neither is set.
fn compose(base: &str, lead: Option<&str>, cjk: Option<&str>) -> Option<String> {
    if lead.is_none() && cjk.is_none() {
        return None;
    }
    let mut parts = Vec::with_capacity(4);
    if let Some(lead) = lead {
        parts.push(quote_family(lead));
    }
    match split_first_family(base) {
        Some((first, rest)) => {
            parts.push(first.to_owned());
            if let Some(cjk) = cjk {
                parts.push(quote_family(cjk));
            }
            if !rest.is_empty() {
                parts.push(rest.to_owned());
            }
        }
        None => {
            if let Some(cjk) = cjk {
                parts.push(quote_family(cjk));
            }
        }
    }
    Some(parts.join(", "))
}

/// Splits a CSS `font-family` list into its first entry and the remaining tail, respecting quotes
/// and backslash escapes.
fn split_first_family(stack: &str) -> Option<(&str, &str)> {
    let rest = stack.trim();
    if rest.is_empty() {
        return None;
    }
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, c) in rest.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match quote {
            Some(q) => {
                if c == '\\' {
                    escaped = true;
                } else if c == q {
                    quote = None;
                }
            }
            None => match c {
                '"' | '\'' => quote = Some(c),
                ',' => {
                    let first = rest[..i].trim();
                    let tail = rest[i + 1..].trim();
                    return if first.is_empty() { split_first_family(tail) } else { Some((first, tail)) };
                }
                _ => {}
            },
        }
    }
    Some((rest, ""))
}

/// Quotes and escapes a single installed family name so it survives `nsh_core::for_each_font_family`
/// and `nsh_core::css_font_families` even with commas, quotes, backslashes, or CSS generic names.
pub(crate) fn quote_family(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 2);
    out.push('"');
    for c in name.chars().filter(|c| !c.is_control()) {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use nsh_core::FamilyName;

    use super::{super::base_theme_for, *};

    fn parsed(stack: &str) -> Vec<String> {
        let mut out = Vec::new();
        nsh_core::for_each_font_family(stack, |family| {
            let item = match family {
                FamilyName::System => "system".to_owned(),
                FamilyName::Serif => "serif".to_owned(),
                FamilyName::Monospace => "monospace".to_owned(),
                FamilyName::Rounded => "rounded".to_owned(),
                FamilyName::Named(name) => format!("named:{name}"),
                _ => "other".to_owned(),
            };
            out.push(item);
        });
        out
    }

    #[test]
    fn default_and_same_as_cjk_without_cjk_leave_every_stack_unchanged() {
        for is_ios in [false, true] {
            let base = base_theme_for(is_ios);
            assert_eq!(applied(base.clone(), &Fonts::default()), base);
            assert_eq!(applied(base.clone(), &Fonts { latin: LatinFont::SameAsCjk, cjk: None, mono: None }), base);
        }
    }

    #[test]
    fn desktop_stacks_for_every_combination() {
        let base = base_theme_for(false);

        // Latin only: sans and display lead with Latin; mono is untouched.
        let latin_only =
            applied(base.clone(), &Fonts { latin: LatinFont::Family("Inter".into()), cjk: None, mono: None });
        assert_eq!(latin_only.font_sans.as_deref(), Some("\"Inter\", Geist, system-ui, sans-serif"));
        assert_eq!(latin_only.font("font-display").as_deref(), Some("\"Inter\", Archivo, Geist, sans-serif"));
        assert_eq!(latin_only.font_mono, base.font_mono);

        // CJK only: base's first family leads, chosen CJK follows before the rest of the base.
        let cjk_only =
            applied(base.clone(), &Fonts { latin: LatinFont::Own, cjk: Some("Songti SC".into()), mono: None });
        assert_eq!(cjk_only.font_sans.as_deref(), Some("Geist, \"Songti SC\", system-ui, sans-serif"));
        assert_eq!(cjk_only.font("font-display").as_deref(), Some("Archivo, \"Songti SC\", Geist, sans-serif"));
        assert_eq!(cjk_only.font_mono.as_deref(), Some("'JetBrains Mono', \"Songti SC\", ui-monospace, monospace"));

        // Both Latin and CJK: Latin leads sans/display, base first second, CJK third; mono ignores Latin.
        let both = applied(
            base.clone(),
            &Fonts { latin: LatinFont::Family("Inter".into()), cjk: Some("Songti SC".into()), mono: None },
        );
        assert_eq!(both.font_sans.as_deref(), Some("\"Inter\", Geist, \"Songti SC\", system-ui, sans-serif"));
        assert_eq!(both.font("font-display").as_deref(), Some("\"Inter\", Archivo, \"Songti SC\", Geist, sans-serif"));
        assert_eq!(both.font_mono.as_deref(), Some("'JetBrains Mono', \"Songti SC\", ui-monospace, monospace"));

        // SameAsCjk with a CJK family: CJK leads sans/display once; mono stays JetBrains Mono first.
        let same_as_cjk =
            applied(base.clone(), &Fonts { latin: LatinFont::SameAsCjk, cjk: Some("Songti SC".into()), mono: None });
        assert_eq!(same_as_cjk.font_sans.as_deref(), Some("\"Songti SC\", Geist, system-ui, sans-serif"));
        assert_eq!(same_as_cjk.font("font-display").as_deref(), Some("\"Songti SC\", Archivo, Geist, sans-serif"));
        assert_eq!(same_as_cjk.font_mono.as_deref(), Some("'JetBrains Mono', \"Songti SC\", ui-monospace, monospace"));

        // Mono only: sans/display untouched; mono leads with chosen mono, JetBrains Mono second.
        let mono_only = applied(base.clone(), &Fonts { latin: LatinFont::Own, cjk: None, mono: Some("Menlo".into()) });
        assert_eq!(mono_only.font_sans, base.font_sans);
        assert_eq!(mono_only.font("font-display"), base.font("font-display"));
        assert_eq!(mono_only.font_mono.as_deref(), Some("\"Menlo\", 'JetBrains Mono', ui-monospace, monospace"));

        // All three: Latin on sans/display, mono on mono, CJK after base's first in all three.
        let all_three = applied(
            base.clone(),
            &Fonts {
                latin: LatinFont::Family("Inter".into()),
                cjk: Some("Songti SC".into()),
                mono: Some("Menlo".into()),
            },
        );
        assert_eq!(all_three.font_sans.as_deref(), Some("\"Inter\", Geist, \"Songti SC\", system-ui, sans-serif"));
        assert_eq!(
            all_three.font("font-display").as_deref(),
            Some("\"Inter\", Archivo, \"Songti SC\", Geist, sans-serif")
        );
        assert_eq!(
            all_three.font_mono.as_deref(),
            Some("\"Menlo\", 'JetBrains Mono', \"Songti SC\", ui-monospace, monospace")
        );
    }

    #[test]
    fn ios_stacks_preserve_system_ui_and_archivo_headings() {
        let base = base_theme_for(true);
        assert_eq!(base.font_sans.as_deref(), Some("system-ui"));
        assert_eq!(base.font("font-display").as_deref(), Some("Archivo, system-ui"));

        let latin_only =
            applied(base.clone(), &Fonts { latin: LatinFont::Family("Helvetica".into()), cjk: None, mono: None });
        assert_eq!(latin_only.font_sans.as_deref(), Some("\"Helvetica\", system-ui"));
        assert_eq!(latin_only.font("font-display").as_deref(), Some("\"Helvetica\", Archivo, system-ui"));

        let cjk_only =
            applied(base.clone(), &Fonts { latin: LatinFont::Own, cjk: Some("Songti SC".into()), mono: None });
        assert_eq!(cjk_only.font_sans.as_deref(), Some("system-ui, \"Songti SC\""));
        assert_eq!(cjk_only.font("font-display").as_deref(), Some("Archivo, \"Songti SC\", system-ui"));
        assert_eq!(cjk_only.font_mono.as_deref(), Some("'JetBrains Mono', \"Songti SC\", ui-monospace, monospace"));

        let both = applied(
            base.clone(),
            &Fonts { latin: LatinFont::Family("Helvetica".into()), cjk: Some("Songti SC".into()), mono: None },
        );
        assert_eq!(both.font_sans.as_deref(), Some("\"Helvetica\", system-ui, \"Songti SC\""));
        assert_eq!(both.font("font-display").as_deref(), Some("\"Helvetica\", Archivo, \"Songti SC\", system-ui"));

        let same_as_cjk = applied(
            base.clone(),
            &Fonts { latin: LatinFont::SameAsCjk, cjk: Some("Songti SC".into()), mono: Some("Menlo".into()) },
        );
        assert_eq!(same_as_cjk.font_sans.as_deref(), Some("\"Songti SC\", system-ui"));
        assert_eq!(same_as_cjk.font("font-display").as_deref(), Some("\"Songti SC\", Archivo, system-ui"));
        assert_eq!(
            same_as_cjk.font_mono.as_deref(),
            Some("\"Menlo\", 'JetBrains Mono', \"Songti SC\", ui-monospace, monospace")
        );
    }

    #[test]
    fn names_with_commas_quotes_backslashes_and_generics_survive_parsing() {
        let tricky = ["ACME, Inc", "serif", "system-ui", "monospace", r#"A"B"#, "A'B", r"A\B", r#"A\"B\"#];
        let base = base_theme_for(false);
        for name in tricky {
            let themed = applied(
                base.clone(),
                &Fonts {
                    latin: LatinFont::Family(name.into()),
                    cjk: Some("PingFang, SC".into()),
                    mono: Some(name.into()),
                },
            );
            let sans = themed.font_sans.as_deref().unwrap();
            let expected_sans = vec![
                format!("named:{name}"),
                "named:Geist".to_owned(),
                "named:PingFang, SC".to_owned(),
                "system".to_owned(),
                "system".to_owned(),
            ];
            assert_eq!(parsed(sans), expected_sans, "for_each_font_family failed on {sans}");
            // Must also survive round-tripping through css_font_families (used by Terminal/Editor).
            let css = nsh_core::css_font_families(sans);
            assert_eq!(parsed(&css), expected_sans, "css_font_families broke {sans} -> {css}");

            let mono = themed.font_mono.as_deref().unwrap();
            let expected_mono = vec![
                format!("named:{name}"),
                "named:JetBrains Mono".to_owned(),
                "named:PingFang, SC".to_owned(),
                "monospace".to_owned(),
                "monospace".to_owned(),
            ];
            assert_eq!(parsed(mono), expected_mono, "mono failed on {mono}");
            assert_eq!(parsed(&nsh_core::css_font_families(mono)), expected_mono);
        }
    }
}
