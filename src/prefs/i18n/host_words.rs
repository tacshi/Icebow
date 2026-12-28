//! Sentences the host writes in English (step notes, live status, request cards, instruction and
//! permission names), said in the person's language at display time, so sessions kept before
//! carry over too. Each `host.*` catalog entry's English text is the host's sentence, with
//! `%{name}` where it puts something of its own.

use std::sync::OnceLock;

use nsh_core::prelude::SharedString;

use super::{EN_JSON, parse_catalog, tr, tr_args};

struct Pattern {
    key: String,
    /// The fixed words around the holes: one more of them than `holes`.
    words: Vec<String>,
    holes: Vec<String>,
}

fn patterns() -> &'static [Pattern] {
    static PATTERNS: OnceLock<Vec<Pattern>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        let mut all: Vec<Pattern> = parse_catalog(EN_JSON)
            .into_iter()
            .filter(|(key, _)| key.starts_with("host."))
            .map(|(key, english)| {
                let mut words = Vec::new();
                let mut holes = Vec::new();
                let mut rest = english.as_str();
                while let Some((before, after)) = rest.split_once("%{")
                    && let Some((hole, after)) = after.split_once('}')
                {
                    words.push(before.to_owned());
                    holes.push(hole.to_owned());
                    rest = after;
                }
                words.push(rest.to_owned());
                Pattern { key, words, holes }
            })
            // "%{rest} and %{last}" only joins a list; it is no sentence of its own.
            .filter(|pattern| pattern.words.iter().map(String::len).sum::<usize>() > 5 || pattern.holes.is_empty())
            .collect();
        // The sentence with the most fixed words wins.
        all.sort_by_key(|pattern| {
            std::cmp::Reverse((pattern.words.iter().map(String::len).sum::<usize>(), pattern.holes.len()))
        });
        all
    })
}

impl Pattern {
    /// What fills each hole, when `text` is this sentence.
    fn filled<'a>(&self, text: &'a str) -> Option<Vec<&'a str>> {
        let mut rest = text.strip_prefix(self.words[0].as_str())?;
        if self.holes.is_empty() {
            return rest.is_empty().then(Vec::new);
        }
        let mut filled = Vec::new();
        for (at, after) in self.words.iter().enumerate().skip(1) {
            let found = if at + 1 == self.words.len() {
                rest.strip_suffix(after.as_str()).map(str::len)?
            } else {
                rest.find(after.as_str())?
            };
            if found == 0 {
                return None;
            }
            filled.push(&rest[..found]);
            rest = &rest[found + if at + 1 == self.words.len() { 0 } else { after.len() }..];
        }
        Some(filled)
    }
}

/// A value the host put into a sentence, itself said in the person's language when it is one of
/// the host's own words.
fn word(value: &str) -> String {
    patterns()
        .iter()
        .find(|pattern| pattern.holes.is_empty() && pattern.words[0] == value)
        .map_or_else(|| value.to_owned(), |pattern| tr(&pattern.key).to_string())
}

/// `a, b and c`, joined as the person's language joins a list's last name.
fn listed(names: &str) -> String {
    match names.rsplit_once(" and ") {
        Some((rest, last)) => tr_args("host.rest_and_last", &[("rest", &rest), ("last", &last)]).to_string(),
        None => names.to_owned(),
    }
}

/// `text` in the person's language where the host wrote it, unchanged otherwise. Reading this
/// inside a reactive binding follows the language.
pub(crate) fn said(text: &str) -> SharedString {
    for pattern in patterns() {
        let Some(filled) = pattern.filled(text) else { continue };
        if pattern.holes.is_empty() {
            return tr(&pattern.key);
        }
        let values: Vec<String> = pattern
            .holes
            .iter()
            .zip(&filled)
            .map(|(hole, value)| match hole.as_str() {
                "files" => listed(value),
                // A sentence a longer one carries on from.
                "said" => said(value).to_string(),
                _ => word(value),
            })
            .collect();
        let args: Vec<(&str, &dyn std::fmt::Display)> =
            pattern.holes.iter().zip(&values).map(|(hole, value)| (hole.as_str(), value as _)).collect();
        return tr_args(&pattern.key, &args);
    }
    SharedString::from(text.to_owned())
}

/// A step's leading verb (`Read`, `Edit`), with the plugin or computer named before it kept.
pub(crate) fn verb(verb: &str) -> SharedString {
    let (prefix, bare) = verb.rsplit_once(": ").map_or((None, verb), |(prefix, bare)| (Some(prefix), bare));
    let key = match bare {
        "Read" => "app.verb.read",
        "Edit" => "common.edit",
        "Write" => "app.verb.write",
        "Append" => "app.verb.append",
        "Create" => "app.verb.create",
        "Update" => "common.update",
        "View" => "app.verb.view",
        "Analyzed" => "app.verb.analyzed",
        "Analyze" => "app.verb.analyze",
        "File" => "app.verb.file",
        _ => return SharedString::from(verb.to_owned()),
    };
    match prefix {
        Some(prefix) => SharedString::from(format!("{prefix}: {}", tr(key))),
        None => tr(key),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_sentences_are_read_back_as_they_were_written() {
        for text in [
            "Attached a.png and b.png",
            "Works on a new branch from main, w-abc123, in a folder of its own",
            "You chose \u{201c}Allow once\u{201d} \u{2014} Run git push",
            "Running a command\u{2026}",
            "tides was not copied here for this command, so the answer may be out of date: it is too large to copy.",
            "To sessions with Icebow\u{2019}s tools",
            "Tidy the tide tables",
            "Moved task 12 back to To do: Drafts: keep them",
        ] {
            assert_eq!(said(text).as_str(), text);
        }
    }
}
