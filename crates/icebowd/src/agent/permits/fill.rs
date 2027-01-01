//! Words the shell fills in with the files they fit, as `*.rs`.

/// Whether `part` of a path fits more than the one name it is.
pub(super) fn is_filled(part: &str) -> bool {
    part.contains(fills)
}

/// Whether `c` has a word filled in.
pub(super) fn fills(c: char) -> bool {
    matches!(c, '*' | '?' | '[')
}

/// Whether `part` fits every name, or every one that starts with no dot, and so says nothing of any.
pub(super) fn fits_all(part: &str) -> bool {
    !part.is_empty() && part.chars().all(|c| c == '*')
}

/// Whether `part` may fit a file called `name`: in any case, and with any letter for a `[set]` of them.
/// Without `dots` a name that starts with a dot is fit by what starts with one alone, as in a shell.
pub(super) fn fits(part: &str, name: &str, dots: bool) -> bool {
    if !dots && name.starts_with('.') && !part.starts_with('.') && !part.starts_with("[.") {
        return false;
    }
    let part = pieces(part);
    let name: Vec<char> = name.chars().collect();
    let (mut p, mut n) = (0, 0);
    // Where the last `*` was, and how much of the name it stands for so far.
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        match part.get(p) {
            Some(Piece::Any) => {
                star = Some((p, n));
                p += 1;
            }
            Some(piece) if piece.is(name[n]) => {
                p += 1;
                n += 1;
            }
            _ => {
                let Some((at, covered)) = star else { return false };
                star = Some((at, covered + 1));
                p = at + 1;
                n = covered + 1;
            }
        }
    }
    part[p..].iter().all(|piece| matches!(piece, Piece::Any))
}

enum Piece {
    /// Any letters, or none.
    Any,
    /// Any one letter.
    One,
    Letter(char),
}

impl Piece {
    fn is(&self, c: char) -> bool {
        match self {
            Self::Any => false,
            Self::One => true,
            Self::Letter(letter) => letter.to_lowercase().eq(c.to_lowercase()),
        }
    }
}

fn pieces(part: &str) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut left = part;
    while let Some(c) = left.chars().next() {
        left = &left[c.len_utf8()..];
        pieces.push(match c {
            '*' => Piece::Any,
            '?' => Piece::One,
            // A `]` right after the `[`, or after what turns it round, is a letter of the set.
            '[' => match left.char_indices().skip(1).find(|(at, c)| *c == ']' && !matches!(&left[..*at], "!" | "^")) {
                Some((end, _)) => {
                    left = &left[end + 1..];
                    Piece::One
                }
                None => Piece::Letter(c),
            },
            _ => Piece::Letter(c),
        });
    }
    pieces
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_fits_what_the_shell_would_fill_it_in_with() {
        for (part, name) in [
            (".npmr?", ".npmrc"),
            (".npm*", ".NPMRC"),
            (".[mn]pmrc", ".npmrc"),
            (".[]n]pmrc", ".npmrc"),
            ("conf*", "config"),
            ("*", "config"),
            ("c*f*g", "config"),
            ("config", "Config"),
            (".*", ".ssh"),
            ("**", "a"),
        ] {
            assert!(fits(part, name, false), "{part} fits {name}");
        }
        for (part, name) in [("*", ".npmrc"), ("?npmrc", ".npmrc"), ("conf?", "config"), ("c[", "config"), ("", "a")] {
            assert!(!fits(part, name, false), "{part} does not fit {name}");
        }
        assert!(fits("*npm*", ".npmrc", true) && fits("?npmrc", ".npmrc", true));
        let long = "a".repeat(200);
        assert!(!fits(&"*a".repeat(60), &format!("{long}b"), false), "and is told at once");
    }
}
