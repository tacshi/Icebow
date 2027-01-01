//! How PowerShell writes text in a command line, and which of its words are more than their text.

use std::collections::HashMap;

/// Variables PowerShell sets or heeds itself, which are no text of the line's own.
const ITS_OWN: &[&str] = &[
    "_",
    "args",
    "confirmpreference",
    "debugpreference",
    "env",
    "error",
    "erroractionpreference",
    "global",
    "informationpreference",
    "input",
    "local",
    "ofs",
    "private",
    "pscmdlet",
    "psdefaultparametervalues",
    "psitem",
    "psmoduleautoloadingpreference",
    "progresspreference",
    "script",
    "using",
    "verbosepreference",
    "warningpreference",
    "whatifpreference",
];

/// Programs of their own, which PowerShell hands each word as it is. It reads the words of its own
/// commands, and of scripts as `npm` is, once more: as lists, parameters and places of its drives.
const NATIVE: &str = "git gh glab tea cargo rustc rustfmt go rg fd jq node python python3 uv docker docker-compose \
    kubectl terraform make cmake";

fn starts_name(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn in_name(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The name that starts at `at`, and where it ends.
fn name_at(chars: &[char], at: usize) -> Option<(String, usize)> {
    chars.get(at).copied().filter(|c| starts_name(*c))?;
    let end = at + chars[at..].iter().take_while(|c| in_name(**c)).count();
    Some((chars[at..end].iter().collect::<String>().to_ascii_lowercase(), end))
}

pub(super) fn ends_word(next: Option<char>) -> bool {
    matches!(next, None | Some(' ' | '\t' | '\r' | '\n' | ';' | '|' | '&' | ')'))
}

/// Whether PowerShell takes one of `line`'s letters for a quote that looks like none.
pub(super) fn has_other_quotes(line: &str) -> bool {
    line.contains(|c| matches!(c, '\u{2018}'..='\u{201f}'))
}

/// Whether PowerShell takes `c` for a dash, as the one before an option.
pub(super) fn is_other_dash(c: char) -> bool {
    matches!(c, '\u{2013}'..='\u{2015}')
}

/// The text in single quotes from `at`, just after the opening one, and where the line goes on. Two
/// quotes stand for one.
pub(super) fn single_quoted(chars: &[char], mut at: usize) -> Option<(String, usize)> {
    let mut out = String::new();
    loop {
        let c = *chars.get(at)?;
        at += 1;
        if c != '\'' {
            out.push(c);
        } else if chars.get(at) == Some(&'\'') {
            out.push('\'');
            at += 1;
        } else {
            return Some((out, at));
        }
    }
}

/// What a letter after a backtick stands for. None for `e` and `u`, which are more than themselves in
/// some versions alone.
fn escaped(c: char) -> Option<char> {
    Some(match c {
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        '0' => '\0',
        'a' => '\u{7}',
        'b' => '\u{8}',
        'f' => '\u{c}',
        'v' => '\u{b}',
        'e' | 'u' => return None,
        other => other,
    })
}

/// The text in double quotes from `at`, just after the opening one, and where the line goes on. None when
/// it has more in it than text and the variables `known` from before in the line.
pub(super) fn double_quoted(chars: &[char], mut at: usize, known: &HashMap<String, String>) -> Option<(String, usize)> {
    let mut out = String::new();
    loop {
        let c = *chars.get(at)?;
        at += 1;
        match c {
            '"' if chars.get(at) != Some(&'"') => return Some((out, at)),
            '"' => {
                out.push('"');
                at += 1;
            }
            '`' => {
                out.push(escaped(*chars.get(at)?)?);
                at += 1;
            }
            '$' => {
                let (name, end) = name_at(chars, at)?;
                if matches!(chars.get(end), Some(':' | '.' | '[' | '(')) {
                    return None;
                }
                out.push_str(known.get(&name)?);
                at = end;
            }
            _ => out.push(c),
        }
    }
}

/// The text of a here-string, `@'` to `'@` or the same with `"`, from just after the opening `quote`, and
/// where the line goes on. One in double quotes has no variable in it.
pub(super) fn here_string(chars: &[char], quote: char, after_quote: usize) -> Option<(String, usize)> {
    let mut at = after_quote + chars[after_quote..].iter().take_while(|c| matches!(c, ' ' | '\t')).count();
    at += usize::from(chars.get(at) == Some(&'\r'));
    chars.get(at).filter(|c| **c == '\n')?;
    at += 1;
    let mut lines: Vec<String> = Vec::new();
    loop {
        if chars[at..].starts_with(&[quote, '@']) {
            let end = at + 2;
            return ends_word(chars.get(end).copied()).then(|| (lines.join("\n"), end));
        }
        let line = &chars[at..at + chars[at..].iter().position(|c| *c == '\n')?];
        at += line.len() + 1;
        let line = line.strip_suffix(&['\r']).unwrap_or(line);
        // Alone, it ends a line too.
        if line.contains(&'\r') {
            return None;
        }
        let mut text = String::new();
        let mut letters = line.iter();
        while let Some(&c) = letters.next() {
            match c {
                '`' if quote == '"' => text.push(escaped(*letters.next()?)?),
                '$' if quote == '"' => return None,
                _ => text.push(c),
            }
        }
        lines.push(text);
    }
}

/// The variable a command of the form `$name = 'text'` sets, from just after the `$`, and where the line
/// goes on. None when it sets it to more than text.
pub(super) fn assignment(chars: &[char], after_dollar: usize) -> Option<(String, String, usize)> {
    let blanks = |at: usize| at + chars[at..].iter().take_while(|c| matches!(c, ' ' | '\t')).count();
    let (name, end) = name_at(chars, after_dollar).filter(|(name, _)| !ITS_OWN.contains(&name.as_str()))?;
    let equals = blanks(end);
    chars.get(equals).filter(|c| **c == '=')?;
    let at = blanks(equals + 1);
    let (text, end) = match (chars.get(at)?, chars.get(at + 1)) {
        ('@', Some(quote @ ('\'' | '"'))) => here_string(chars, *quote, at + 2)?,
        ('\'', _) => single_quoted(chars, at + 1)?,
        ('"', _) => double_quoted(chars, at + 1, &HashMap::new())?,
        _ => return None,
    };
    let end = blanks(end);
    let ends = match chars.get(end) {
        None | Some('\n' | '\r' | ';') => true,
        Some('&') => chars.get(end + 1) == Some(&'&'),
        _ => false,
    };
    ends.then_some((name, text, end))
}

/// The variable a word is, from just after its `$`, of those `known`, and where the line goes on.
pub(super) fn variable<'a>(
    chars: &[char],
    after_dollar: usize,
    known: &'a HashMap<String, String>,
) -> Option<(&'a str, usize)> {
    let (name, end) = name_at(chars, after_dollar)?;
    ends_word(chars.get(end).copied()).then_some((known.get(&name)?.as_str(), end))
}

/// Whether a word of `program` is no more than its `text`, `bare` when written without quotes.
pub(super) fn is_its_text(program: &str, text: &str, bare: bool) -> bool {
    // Windows PowerShell 5.1 (and PowerShell 7 in Legacy mode or for `.cmd`) passes `"` unescaped
    // and lets a spaced argument ending in `\` escape its closing quote, splitting or merging argv.
    if text.contains('"') || (text.contains(char::is_whitespace) && text.ends_with('\\')) {
        return false;
    }
    // `--%` has all after it read by other rules, and `@name` stands for what a variable has in it.
    if bare && (text.starts_with("--%") || text.starts_with('@')) {
        return false;
    }
    let is_option = text.strip_prefix('-').is_some_and(|rest| rest.starts_with(|c: char| starts_name(c) || c == '?'));
    // `-foo.bar` comes to a program as two words.
    if bare && is_option && text.split('=').next().is_some_and(|name| name.contains('.')) {
        return false;
    }
    if NATIVE.split_whitespace().any(|native| native == program) {
        return true;
    }
    let is_list_or_named = bare && (text.contains(',') || is_option && text.contains(':'));
    !is_list_or_named && !is_on_a_drive(text)
}

/// Whether `text` may be a place on one of PowerShell's drives, as `env:TOKEN`, and not on a disk by its
/// whole path.
fn is_on_a_drive(text: &str) -> bool {
    let Some((drive, place)) = text.split_once(':') else { return false };
    let is_drive = drive.starts_with(starts_name) && drive.chars().all(|c| in_name(c) || matches!(c, '.' | '\\' | '-'));
    let is_disk = drive.len() == 1 && place.starts_with(['/', '\\']);
    let is_address = matches!(drive, "http" | "https") && place.starts_with("//");
    is_drive && !is_disk && !is_address && !place.starts_with(char::is_whitespace)
}
