//! The one command substitution whose words tell all it does: `$(cat <<'EOF' ...)`, which says what is
//! between. Nothing in it is run or filled in, for its delimiter is quoted.

/// What the `$(cat <<'EOF' ...)` whose `(` is at `open` says, and where the line goes on after it. None
/// for any other, and for one that not every shell ends at the same place.
pub(super) fn quoted_cat(chars: &[char], open: usize) -> Option<(String, usize)> {
    let blanks = |at: usize| at + chars[at..].iter().take_while(|c| matches!(c, ' ' | '\t')).count();
    let after = |at: usize, text: &str| {
        chars.get(at..)?.starts_with(&text.chars().collect::<Vec<_>>()).then(|| at + text.len())
    };
    let cat = after(blanks(after(open, "(")?), "cat")?;
    let sign = blanks(cat);
    if sign == cat {
        return None;
    }
    let sign = after(sign, "<<")?;
    let (sign, strips_tabs) = after(sign, "-").map_or((sign, false), |sign| (sign, true));
    let start = after(blanks(sign), "'")?;
    let length = chars[start..].iter().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-')).count();
    let name = &chars[start..start + length];
    let mut at = after(start + length, "'").filter(|_| length > 0)?;
    // To most shells a carriage return here is part of the delimiter, and only a line with one ends it.
    let crlf = chars.get(at) == Some(&'\r');
    let delimiter = [name, if crlf { &['\r'] } else { &[] }].concat();
    at = after(blanks(at + usize::from(crlf)), "\n")?;

    let mut said: Vec<String> = Vec::new();
    loop {
        let line = &chars[at..at + chars[at..].iter().position(|c| *c == '\n')?];
        at += line.len() + 1;
        let unindented = &line[line.iter().take_while(|c| **c == '\t').count()..];
        let line = if strips_tabs { unindented } else { line };
        if line == delimiter {
            break;
        }
        // Bash 3.2 and 5.2 end it at `EOF)` too, and the one of Git for Windows may at `EOF` alone.
        if unindented.starts_with(name) {
            return None;
        }
        said.push(line.strip_suffix(&['\r']).filter(|_| crlf).unwrap_or(line).iter().collect());
    }
    while chars.get(at).is_some_and(|c| matches!(c, ' ' | '\t' | '\n') || (crlf && *c == '\r')) {
        at += 1;
    }
    let goes_on = after(at, ")")?;
    old_bash_agrees(chars, open, at).then(|| (said.join("\n"), goes_on))
}

/// Whether bash 3.2, which is the one macOS has, ends the substitution that opens at `open` with the `)`
/// at `close` too. It looks for a `)` in no quotes that closes no `(` of its own, and knows of no
/// heredoc there. Where it finds none it runs nothing.
fn old_bash_agrees(chars: &[char], open: usize, close: usize) -> bool {
    let mut deep = 0;
    let mut quote = None;
    let mut at = open;
    while let Some(&c) = chars.get(at) {
        let next = chars.get(at + 1);
        match (quote, c) {
            (Some('\''), _) if c != '\'' => {}
            (_, '\\') => at += 1,
            // What is in there may have quotes of its own.
            (Some('"'), '`') => return false,
            (Some('"'), '$') if matches!(next, Some('(' | '{' | '[')) => return false,
            (None, '$') if next == Some(&'\'') => return false,
            (Some(quoted), _) if quoted == c => quote = None,
            (None, '\'' | '"' | '`') => quote = Some(c),
            (None, '(') => deep += 1,
            (None, ')') => {
                deep -= 1;
                if deep == 0 {
                    return at == close;
                }
            }
            _ => {}
        }
        at += 1;
    }
    true
}
