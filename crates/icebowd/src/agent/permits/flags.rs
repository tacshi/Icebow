//! Reads the options of a command as the program itself does: several short ones in one word, a
//! value in the same word or the next, a long one shortened, and none after `--`.
//!
//! What a program takes is told by its tables, each a list of options by the name they go by:
//!
//! - `--oneline` takes nothing, and `--[no-]edit` is two options, `--edit` and `--no-edit`
//! - `--max-count=` takes a value, in the same word or the next
//! - `--stat?` may have one, in the same word alone
//! - `--file@` takes the name of a file
//! - `-#` is a number, as in `git log -5`
//! - `--force!` is never to go by unasked
//!
//! An option that takes the next word must be `=` or `@`, and one that does not must not: else the
//! word after it is taken for something else than it is.

/// How a program's options are written.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Style {
    /// As git and the GNU tools do: a long option may be shortened, as `--del` for `--delete`.
    Shortened,
    /// As `gh` does: none may, and a short one may have its value after `=`, as `-X=DELETE`.
    Whole,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Takes {
    Nothing,
    /// A value in the same word, or none.
    Maybe,
    Value,
    File,
    /// No matter what: it is not to go by unasked.
    Gated,
}

/// What the options and words of one command were read as.
#[derive(Default)]
pub(super) struct Given<'a> {
    options: Vec<(&'static str, Option<&'a str>)>,
    words: Vec<&'a str>,
    files: Vec<&'a str>,
    /// What came with options no table knows, any of which may be a file's name.
    strays: Vec<&'a str>,
    unknown: bool,
    gated: bool,
    dashes: bool,
    /// How many of the command's words were read.
    read: usize,
}

impl<'a> Given<'a> {
    /// The options of `args`, all of them, by what `tables` know; the first table that knows one
    /// has it its way.
    pub(super) fn all(args: &'a [String], tables: &[&'static str], style: Style) -> Self {
        Self::read(args, tables, style, false)
    }

    /// Only those before the first word that is none, as the options of `git` itself are.
    pub(super) fn leading(args: &'a [String], tables: &[&'static str], style: Style) -> Self {
        Self::read(args, tables, style, true)
    }

    fn read(args: &'a [String], tables: &[&'static str], style: Style, leading: bool) -> Self {
        let mut given = Self::default();
        while let Some(arg) = args.get(given.read).map(String::as_str) {
            if arg == "--" {
                given.dashes = true;
                given.read += 1;
                if !leading {
                    given.words.extend(args[given.read..].iter().map(String::as_str));
                    given.read = args.len();
                }
                break;
            }
            if !arg.starts_with('-') || arg == "-" {
                if leading {
                    break;
                }
                given.words.push(arg);
                given.read += 1;
                continue;
            }
            given.read += 1;
            let next = args.get(given.read).map(String::as_str);
            let took_next = match arg.strip_prefix("--") {
                Some(long) => given.long(long, next, tables, style),
                None => given.short(&arg[1..], next, tables, style),
            };
            given.read += usize::from(took_next);
        }
        given
    }

    /// Reads one long option, and whether it took the word after it.
    fn long(&mut self, long: &'a str, next: Option<&'a str>, tables: &[&'static str], style: Style) -> bool {
        let (name, value) = long.split_once('=').map_or((long, None), |(name, value)| (name, Some(value)));
        match find(tables, |known| is_long(known, name)) {
            Some((_, Takes::Nothing)) if value.is_some() => self.stray(value),
            Some((known, takes)) => return self.take(known, takes, value, next),
            None => {
                let shortens = |known: &str| style == Style::Shortened && known.starts_with(&format!("--{name}"));
                // Which option a shortened one is depends on all there are; what it may be counts.
                self.gated |= options(tables).any(|(known, takes)| takes == Takes::Gated && shortens(known));
                self.stray(value);
            }
        }
        false
    }

    /// Reads the short options of one word, and whether the last took the word after it.
    fn short(&mut self, bundle: &'a str, next: Option<&'a str>, tables: &[&'static str], style: Style) -> bool {
        let mut left = bundle;
        while let Some(letter) = left.chars().next() {
            let rest = &left[letter.len_utf8()..];
            if letter.is_ascii_digit() && find(tables, |known| known == "-#").is_some() {
                left = left.trim_start_matches(|c: char| c.is_ascii_digit());
                continue;
            }
            let is = |known: &str| known.strip_prefix('-').is_some_and(|known| known.chars().eq([letter]));
            match find(tables, is) {
                Some((known, Takes::Nothing)) => self.options.push((known, None)),
                Some((known, takes)) => {
                    let value = if style == Style::Whole { rest.strip_prefix('=').unwrap_or(rest) } else { rest };
                    return self.take(known, takes, Some(value).filter(|value| !value.is_empty()), next);
                }
                None => {
                    // It may take nothing, and the ones after it count; or a value, which they are.
                    let gates = |known: &str| known.len() == 2 && rest.contains(&known[1..]);
                    self.gated |= options(tables).any(|(known, takes)| takes == Takes::Gated && gates(known));
                    self.stray(Some(rest));
                    return false;
                }
            }
            left = rest;
        }
        false
    }

    fn take(&mut self, known: &'static str, takes: Takes, value: Option<&'a str>, next: Option<&'a str>) -> bool {
        match takes {
            Takes::Gated => {
                self.gated = true;
                self.strays.extend(value);
                return false;
            }
            Takes::Nothing | Takes::Maybe => {
                self.options.push((known, value));
                return false;
            }
            Takes::Value | Takes::File => {}
        }
        let Some(taken) = value.or(next) else {
            self.unknown = true;
            return false;
        };
        self.options.push((known, Some(taken)));
        if takes == Takes::File {
            self.files.push(taken);
        }
        value.is_none()
    }

    /// An option no table knows, with what came in the same word: a file's name may start anywhere in it.
    fn stray(&mut self, value: Option<&'a str>) {
        self.unknown = true;
        let Some(value) = value.filter(|value| !value.is_empty()) else { return };
        self.strays.push(value);
        if let Some(at) = value.find(['~', '/', '\\']).filter(|at| *at > 0) {
            self.strays.push(&value[at..]);
        }
    }

    /// Whether one of `names` is given, each as its table has it, without what it takes.
    pub(super) fn has(&self, names: &[&str]) -> bool {
        self.options.iter().any(|(known, _)| names.contains(known))
    }

    /// What `name` was given, each time it was.
    pub(super) fn values(&self, names: &'static [&'static str]) -> impl Iterator<Item = &'a str> + '_ {
        self.options.iter().filter(move |(known, _)| names.contains(known)).filter_map(|(_, value)| *value)
    }

    /// The words that are no options, nor taken by one.
    pub(super) fn words(&self) -> &[&'a str] {
        &self.words
    }

    /// The files named by options known to take one.
    pub(super) fn files(&self) -> &[&'a str] {
        &self.files
    }

    /// What may be a file's name of what came with options nothing is known of.
    pub(super) fn strays(&self) -> &[&'a str] {
        &self.strays
    }

    /// Whether there is an option no table knows.
    pub(super) fn is_unknown(&self) -> bool {
        self.unknown
    }

    /// Whether there is one that is not to go by unasked, or may be one, shortened.
    pub(super) fn is_gated(&self) -> bool {
        self.gated
    }

    /// Whether `--` ended the options.
    pub(super) fn has_dashes(&self) -> bool {
        self.dashes
    }

    /// How many of the command's words were read.
    pub(super) fn len(&self) -> usize {
        self.read
    }
}

/// Whether `args`, past the options of `tables`, start as one of `commands` does: each is the words of one,
/// where `rm|prune` is either. An option no table knows may have taken the word after it, or not; then
/// any later word may be the next.
pub(super) fn starts_as(args: &[String], tables: &[&'static str], commands: &[&str]) -> bool {
    commands.iter().any(|command| starts_as_one(args, tables, &command.split(' ').collect::<Vec<_>>()))
}

fn starts_as_one(args: &[String], tables: &[&'static str], command: &[&str]) -> bool {
    let Some((first, rest)) = command.split_first() else { return true };
    let before = Given::leading(args, tables, Style::Whole);
    let left = &args[before.len()..];
    let may_be_next = if before.is_unknown() { left.len() } else { left.len().min(1) };
    (0..may_be_next)
        .any(|at| first.split('|').any(|word| word == left[at]) && starts_as_one(&left[at + 1..], tables, rest))
}

/// What in `arg` may be a file's name: all of it, or what an option has in the same word, as in
/// `-f/etc/passwd`, `-rnIf../outside` and `--file=../outside`. Which letters of it are options, nobody
/// here knows.
pub(super) fn files_in(arg: &str) -> impl Iterator<Item = &str> {
    let whole = [Some(arg), None, None];
    let may_be = match arg.strip_prefix('-') {
        None | Some("") => whole,
        Some(option) => match option.split_once('=') {
            Some((_, value)) => [Some(value), None, None],
            None if option.starts_with('-') => [None; 3],
            None => {
                let rest = option.chars().next().map(|first| &option[first.len_utf8()..]);
                let from = |starts: &[char]| rest.and_then(|rest| Some(&rest[rest.find(starts)?..]));
                [rest, from(&['~', '/', '\\']), from(&['.'])]
            }
        },
    };
    may_be.into_iter().flatten().filter(|file| !file.is_empty())
}

/// The options of `tables`, each without what it takes. `--[no-]edit` comes twice.
fn options(tables: &[&'static str]) -> impl Iterator<Item = (&'static str, Takes)> {
    tables.iter().flat_map(|table| table.split_whitespace()).map(|option| {
        let takes = match option.as_bytes().last() {
            Some(b'=') => Takes::Value,
            Some(b'?') => Takes::Maybe,
            Some(b'@') => Takes::File,
            Some(b'!') => Takes::Gated,
            _ => return (option, Takes::Nothing),
        };
        (&option[..option.len() - 1], takes)
    })
}

fn find(tables: &[&'static str], is: impl Fn(&str) -> bool) -> Option<(&'static str, Takes)> {
    options(tables).find(|(known, _)| is(known))
}

fn is_long(known: &str, name: &str) -> bool {
    let Some(known) = known.strip_prefix("--") else { return false };
    match known.strip_prefix("[no-]") {
        Some(known) => name == known || name.strip_prefix("no-") == Some(known),
        None => name == known,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: &str = "-v --verbose -n= --max-count= --stat? -F@ --file@ -f! --force! --mirror! --[no-]edit -#";

    fn read(line: &str, style: Style, check: impl FnOnce(&Given)) {
        let args: Vec<String> = line.split(' ').map(str::to_owned).collect();
        check(&Given::all(&args, &[TABLE], style));
    }

    #[test]
    fn options_are_read_as_the_program_does() {
        read("-vn 5 a --stat b --max-count=3 --no-edit -12 -- -f", Style::Shortened, |given| {
            assert_eq!(given.words(), ["a", "b", "-f"]);
            assert_eq!(given.values(&["-n", "--max-count"]).collect::<Vec<_>>(), ["5", "3"]);
            assert!(given.has(&["--stat"]) && given.has(&["--[no-]edit"]) && given.has_dashes());
            assert!(!given.is_gated() && !given.is_unknown());
        });
        read("-vFnotes.md --file more.md", Style::Shortened, |given| {
            assert_eq!(given.files(), ["notes.md", "more.md"]);
        });
        for gated in ["-vf", "--force", "--forc", "--mirr=x", "a --mir"] {
            read(gated, Style::Shortened, |given| assert!(given.is_gated(), "{gated}"));
        }
        read("--forc", Style::Whole, |given| assert!(!given.is_gated() && given.is_unknown()));
        read("-n=5", Style::Whole, |given| assert_eq!(given.values(&["-n"]).collect::<Vec<_>>(), ["5"]));
        for unknown in ["-vz", "--verbos", "--verbose=1", "-n", "--fil=x"] {
            read(unknown, Style::Shortened, |given| assert!(given.is_unknown(), "{unknown}"));
        }
        read("-zn/etc/passwd --fil=/etc/hosts", Style::Shortened, |given| {
            assert_eq!(given.strays(), ["n/etc/passwd", "/etc/passwd", "/etc/hosts"]);
        });
        read("-zvf", Style::Shortened, |given| assert!(given.is_gated()));
        read("-v\u{2014}\u{4e2d} -\u{4e2d}", Style::Shortened, |given| assert!(given.is_unknown()));
    }
}
