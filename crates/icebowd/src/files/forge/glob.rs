//! The patterns Forgejo and Gitea name required checks by.

/// A pattern as those servers read it: `*` stands for any characters, a slash too, `?` for one,
/// `[ab]`, `[a-z]` and `[!a]` for one of some, `{one,two}` for either, and `\` takes the next
/// character as it is.
pub(super) struct Glob(Vec<Part>);

enum Part {
    Exactly(char),
    AnyOne,
    Any,
    OneOf { ranges: Vec<(char, char)>, not: bool },
    Either(Vec<Vec<Part>>),
}

impl Glob {
    /// `None` when `pattern` is not one, as with a bracket that is never closed.
    pub(super) fn parse(pattern: &str) -> Option<Self> {
        let mut rest = pattern.chars();
        let parts = parts(&mut rest, false)?.0;
        Some(Self(parts))
    }

    pub(super) fn matches(&self, name: &str) -> bool {
        let name: Vec<char> = name.chars().collect();
        let mut from = vec![false; name.len() + 1];
        from[0] = true;
        reached(&self.0, &name, from)[name.len()]
    }
}

/// What ended a run of parts.
#[derive(PartialEq)]
enum End {
    Pattern,
    Comma,
    Brace,
}

fn parts(rest: &mut std::str::Chars, in_braces: bool) -> Option<(Vec<Part>, End)> {
    let mut parts = Vec::new();
    while let Some(next) = rest.next() {
        parts.push(match next {
            '*' => Part::Any,
            '?' => Part::AnyOne,
            '\\' => Part::Exactly(rest.next()?),
            '[' => one_of(rest)?,
            '{' => either(rest)?,
            ',' if in_braces => return Some((parts, End::Comma)),
            '}' if in_braces => return Some((parts, End::Brace)),
            other => Part::Exactly(other),
        });
    }
    (!in_braces).then_some((parts, End::Pattern))
}

fn either(rest: &mut std::str::Chars) -> Option<Part> {
    let mut choices = Vec::new();
    loop {
        let (choice, end) = parts(rest, true)?;
        choices.push(choice);
        if end == End::Brace {
            return Some(Part::Either(choices));
        }
    }
}

fn one_of(rest: &mut std::str::Chars) -> Option<Part> {
    let not = rest.as_str().starts_with('!');
    if not {
        rest.next();
    }
    let mut ranges = Vec::new();
    loop {
        let low = match rest.next()? {
            ']' if ranges.is_empty() => return None,
            ']' => return Some(Part::OneOf { ranges, not }),
            '\\' => rest.next()?,
            other => other,
        };
        let mut ahead = rest.clone();
        let high = match (ahead.next(), ahead.next()) {
            (Some('-'), Some(high)) if high != ']' => {
                *rest = ahead;
                if high == '\\' { rest.next()? } else { high }
            }
            _ => low,
        };
        ranges.push((low, high));
    }
}

/// Where in `name` a match of `parts` may end, for each place it may start at in `from`. Going over
/// all places at once keeps a pattern of many stars from taking ever longer.
fn reached(parts: &[Part], name: &[char], from: Vec<bool>) -> Vec<bool> {
    parts.iter().fold(from, |from, part| {
        let one = |fits: &dyn Fn(char) -> bool| {
            let after = from.iter().zip(name).map(|(at, next)| *at && fits(*next));
            std::iter::once(false).chain(after).collect()
        };
        match part {
            Part::Exactly(asked) => one(&|next| next == *asked),
            Part::AnyOne => one(&|_| true),
            Part::OneOf { ranges, not } => {
                one(&|next| ranges.iter().any(|(low, high)| (*low..=*high).contains(&next)) != *not)
            }
            Part::Any => from
                .iter()
                .scan(false, |seen, at| {
                    *seen |= *at;
                    Some(*seen)
                })
                .collect(),
            Part::Either(choices) => {
                let mut all = vec![false; from.len()];
                for choice in choices {
                    let ends = reached(choice, name, from.clone());
                    all.iter_mut().zip(ends).for_each(|(at, end)| *at |= end);
                }
                all
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pattern_matches_whole_names_only() {
        let matches = |pattern: &str, name: &str| Glob::parse(pattern).is_some_and(|glob| glob.matches(name));
        for (pattern, name) in [
            ("ci", "ci"),
            ("ci / *", "ci / test (push)"),
            ("*test*", "a test b"),
            ("c?", "ci"),
            ("*", ""),
            ("{ci,lint} / *", "lint / rust"),
            ("{build{,-arm},test}", "build-arm"),
            ("{build{,-arm},test}", "build"),
            ("test-[0-9]", "test-7"),
            ("test-[!a-c]", "test-d"),
            ("[a\\]-]x", "]x"),
            ("[a-]", "-"),
            ("build \\[push\\]", "build [push]"),
            ("a,b}", "a,b}"),
        ] {
            assert!(matches(pattern, name), "{pattern} {name}");
        }
        for (pattern, name) in [
            ("ci", "ci / test"),
            ("ci / *", "lint"),
            ("c?", "c"),
            ("", "ci"),
            ("*x", "ci"),
            ("{ci,lint}", "other"),
            ("{ci,lint}", "ci,lint"),
            ("test-[0-9]", "test-x"),
            ("test-[!a-c]", "test-b"),
            ("build \\[push\\]", "build p"),
        ] {
            assert!(!matches(pattern, name), "{pattern} {name}");
        }
        for pattern in ["{ci", "ci[", "[]", "[!]", "ci\\"] {
            assert!(Glob::parse(pattern).is_none(), "{pattern}");
        }
    }

    #[test]
    fn a_pattern_of_many_stars_is_soon_matched() {
        let glob = Glob::parse(&"*a".repeat(200)).unwrap();
        assert!(!glob.matches(&format!("{}b", "a".repeat(2_000))));
    }
}
