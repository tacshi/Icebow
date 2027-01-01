//! A command line as its shell reads it: the commands it runs, each as its words, when those words
//! alone tell what it does.

mod heredoc;
mod powershell;

use std::collections::HashMap;

use serde_json::Value;

use super::fill;
use crate::agent::shape;

/// Shell syntax flavor used when parsing an agent's command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(in crate::agent) enum Shell {
    /// POSIX `sh` / `bash` / `zsh`.
    #[default]
    Posix,
    /// PowerShell (`pwsh`, used by Antigravity on Windows): `` ` `` is the escape character (never
    /// command substitution), `\` is a literal path separator, `@'\n...\n'@` / `@"\n...\n"@` are
    /// here-strings, and `$var = <literal>` bindings in the same line can be substituted as values.
    Pwsh,
    /// One of the two, and nothing says which: a line is read when both take it for the same words.
    Either,
}

/// Programs whose name does not tell what allowing them would allow: they run the commands they
/// are given, change what the commands after them see, or are the shell's own words.
const UNTOLD: &str = "sudo doas su env xargs eval exec command builtin nohup time timeout gtimeout nice ionice \
    caffeinate watch parallel script trap source . sh bash zsh fish dash ksh csh tcsh osascript pwsh powershell cmd \
    export set unset declare typeset local readonly alias unalias hash enable shopt setopt unsetopt emulate function \
    coproc if elif then else for while until do case select \
    % foreach foreach-object start-job sajb start-threadjob set-alias new-alias sal nal import-module ipmo";

fn program_name(program: &str) -> &str {
    for ext in [".exe", ".cmd", ".bat", ".com"] {
        if let Some(at) = program.len().checked_sub(ext.len()).filter(|at| *at > 0)
            && program.get(at..).is_some_and(|end| end.eq_ignore_ascii_case(ext))
        {
            return &program[..at];
        }
    }
    program
}

pub(super) fn base_program_lower(program: &str) -> String {
    let stripped = program_name(program);
    let base = stripped.rsplit(['/', '\\']).next().unwrap_or(stripped);
    base.to_ascii_lowercase()
}

/// The command line `call` asks to run, as the agent puts it in the call it asks about.
pub(super) fn command_line(call: &Value) -> Option<&str> {
    let kind = call["kind"].as_str().unwrap_or_default();
    let name = call["name"].as_str().unwrap_or_default();
    let is_exec = kind == "execute"
        || (kind.is_empty()
            && matches!(name, "run_command" | "Bash" | "bash" | "shell" | "terminal" | "execute_command"));
    if !is_exec {
        return None;
    }
    [&call["rawInput"], &call["args"]]
        .into_iter()
        .find_map(|given| ["CommandLine", "command"].into_iter().find_map(|key| given[key].as_str()))
}

/// Whether `call` is of an MCP tool. What a call to run a command is titled tells nothing: it is the
/// command, or words of the agent's own.
pub(super) fn is_mcp_call(call: &Value) -> bool {
    let title = if command_line(call).is_some() { "" } else { call["title"].as_str().unwrap_or_default() };
    shape::is_mcp_call(call, call["name"].as_str().unwrap_or_default(), title)
}

/// The folder a plain `cd` goes to.
pub(super) fn cd_to(command: &[String]) -> Option<&str> {
    match command {
        [cd, folder] if cd == "cd" && !folder.starts_with(['-', '~']) => Some(folder),
        _ => None,
    }
}

/// The folder `call` says its command runs in, when it says one.
pub(super) fn folder_of(call: &Value) -> Option<&str> {
    [&call["rawInput"], &call["args"]].into_iter().find_map(|given| {
        ["Cwd", "cwd", "workdir", "working_directory", "workingDirectory"]
            .into_iter()
            .find_map(|key| given[key].as_str().map(str::trim).filter(|folder| !folder.is_empty()))
    })
}

/// A word as the shell reads it, quotes taken away; bare when written with no quotes or escapes.
struct Word {
    text: String,
    bare: bool,
    /// Whether nothing may be added: PowerShell ends a word that starts with quotes where they do.
    whole: bool,
    /// Whether the shell, or what it runs, fills it in with the files it fits.
    fills: bool,
}

/// What the word after a redirection may be, for the line still to be told by its words.
#[derive(Clone, Copy)]
enum Target {
    /// A file read from: any.
    Read,
    /// A file written to: only /dev/null.
    Write,
    /// Another descriptor, by its number, or `-` to close it. A name here is a file written to.
    Descriptor,
}

/// What has a command run, after the one before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum After {
    /// Its end, by `;` or a line break, whatever came of it; or nothing, for the first.
    #[default]
    End,
    /// That it did well, by `&&`.
    Success,
    /// That it did not, by `||`.
    Failure,
    /// Its start, by `|`.
    Piped,
    /// Its start, by `&`, which has all from the last end on run aside.
    Aside,
}

/// One parsed command in a compound line, alongside any `< file` input redirection targets attached to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ParsedCommand {
    pub after: After,
    pub words: Vec<String>,
    pub reads: Vec<String>,
    /// Those of both that are filled in with the files they fit, as `*.rs` is.
    pub fills: Vec<String>,
    /// Whether they fit names that start with a dot too, as in PowerShell.
    pub fits_dots: bool,
}

/// A command line as it is read, word by word.
#[derive(Default)]
struct Reading {
    shell: Shell,
    commands: Vec<ParsedCommand>,
    after: After,
    words: Vec<Word>,
    reads: Vec<Word>,
    word: Option<Word>,
    target: Option<Target>,
    /// What PowerShell's variables hold that the line sets to no more than text.
    variables: HashMap<String, String>,
    /// Whether the command being read set one.
    sets: bool,
}

impl Reading {
    fn new(shell: Shell) -> Self {
        Self { shell, ..Self::default() }
    }

    fn word(&mut self) -> &mut Word {
        self.word.get_or_insert_with(|| Word { text: String::new(), bare: true, whole: false, fills: false })
    }

    /// Adds `c` to the word. In PowerShell it is the program that fills a word in, quoted or not.
    fn push(&mut self, c: char, bare: bool) {
        let fills = fill::fills(c) && (bare || self.shell == Shell::Pwsh);
        let word = self.word();
        word.text.push(c);
        word.bare &= bare;
        word.fills |= fills;
    }

    fn quoted(&mut self, text: &str) {
        let whole = self.shell == Shell::Pwsh && self.word.is_none();
        let word = self.word();
        word.bare = false;
        word.whole |= whole;
        for c in text.chars() {
            self.push(c, false);
        }
    }

    /// Reads what is in double quotes from `at`, just after the opening one, and goes on just
    /// after the closing one; None when it runs a command, or never closes.
    fn double_quoted(&mut self, chars: &[char], mut at: usize) -> Option<usize> {
        if self.shell == Shell::Pwsh {
            let (text, next_at) = powershell::double_quoted(chars, at, &self.variables)?;
            self.quoted(&text);
            return Some(next_at);
        }
        self.quoted("");
        loop {
            let c = *chars.get(at)?;
            at += 1;
            match c {
                '"' => return Some(at),
                '`' => return None,
                '$' => {
                    let (body, next_at) = heredoc::quoted_cat(chars, at)?;
                    self.quoted(&body);
                    at = next_at;
                }
                '\\' => match chars.get(at) {
                    Some('\n') => at += 1,
                    Some(&escaped @ ('$' | '`' | '"' | '\\')) => {
                        self.push(escaped, false);
                        at += 1;
                    }
                    _ => self.push('\\', false),
                },
                _ => self.push(c, false),
            }
        }
    }

    /// Ends the word being read: the target of a redirection, which must be one that lets the
    /// line be told by its words, or the command's next word.
    fn end_word(&mut self) -> Option<()> {
        let Some(word) = self.word.take() else { return Some(()) };
        let told = match self.target.take() {
            None => {
                self.words.push(word);
                true
            }
            Some(Target::Read) => {
                self.reads.push(word);
                true
            }
            Some(Target::Write) => word.text == "/dev/null",
            Some(Target::Descriptor) => {
                word.text == "-" || word.text == "/dev/null" || word.text.chars().all(|c| c.is_ascii_digit())
            }
        };
        told.then_some(())
    }

    /// A redirection, after the descriptor it names, if any: the digits written just before it.
    fn redirect(&mut self, target: Target) -> Option<()> {
        let descriptor =
            self.word.as_ref().is_some_and(|word| word.bare && word.text.chars().all(|c| c.is_ascii_digit()));
        if descriptor {
            self.word = None;
        }
        self.end_word()?;
        self.target.replace(target).is_none().then_some(())
    }

    /// Ends the command being read, which must start with a program whose name tells what it does, and
    /// has `next` start the one after it.
    fn end_command(&mut self, next: After) -> Option<()> {
        self.end_word()?;
        if self.target.is_some() {
            return None;
        }
        let words = std::mem::take(&mut self.words);
        let reads = std::mem::take(&mut self.reads);
        let sets = std::mem::take(&mut self.sets);
        let Some(program) = words.first() else {
            // Between two commands only a line break, or a variable set, which always does well.
            self.after = match (self.after, next) {
                (After::End, After::Success) => After::End,
                (After::End, next) => next,
                (After::Success, next) if sets && next != After::Success => next,
                (after, _) => after,
            };
            return reads.is_empty().then_some(());
        };
        let after = std::mem::replace(&mut self.after, next);
        let base = base_program_lower(&program.text);
        let allow_backslash = self.shell == Shell::Pwsh;
        let named = program.bare
            && !base.is_empty()
            && program
                .text
                .chars()
                .all(|c| c.is_alphanumeric() || "._/+@:,%-".contains(c) || (allow_backslash && c == '\\'))
            && !UNTOLD.split_whitespace().any(|untold| untold == base);
        if !named {
            return None;
        }
        let fits_dots = self.shell == Shell::Pwsh;
        if fits_dots && !words.iter().all(|word| powershell::is_its_text(&base, &word.text, word.bare)) {
            return None;
        }
        let fills = words.iter().chain(&reads).filter(|word| word.fills).map(|word| word.text.clone()).collect();
        let texts = |words: Vec<Word>| words.into_iter().map(|word| word.text).collect();
        self.commands.push(ParsedCommand { after, words: texts(words), reads: texts(reads), fills, fits_dots });
        Some(())
    }

    fn parse_line(mut self, line: &str) -> Option<Vec<ParsedCommand>> {
        let in_powershell = self.shell == Shell::Pwsh;
        if in_powershell && powershell::has_other_quotes(line) {
            return None;
        }
        let chars: Vec<char> = line.chars().collect();
        let mut at = 0;
        while let Some(&c) = chars.get(at) {
            let next = chars.get(at + 1).copied();
            at += 1;
            let ends_word = matches!(c, ' ' | '\t' | '\r' | '\n' | ';' | '|' | '&' | '<' | '>');
            if !ends_word && self.word.as_ref().is_some_and(|word| word.whole) {
                return None;
            }
            match c {
                '@' if in_powershell && self.word.is_none() && matches!(next, Some('\'' | '"')) => {
                    let (text, next_at) = powershell::here_string(&chars, next?, at + 1)?;
                    self.quoted(&text);
                    at = next_at;
                }
                '\'' if in_powershell => {
                    let (text, next_at) = powershell::single_quoted(&chars, at)?;
                    self.quoted(&text);
                    at = next_at;
                }
                '\'' => {
                    let end = at + chars[at..].iter().position(|&c| c == '\'')?;
                    self.quoted(&chars[at..end].iter().collect::<String>());
                    at = end + 1;
                }
                '"' => at = self.double_quoted(&chars, at)?,
                '\\' if in_powershell => self.push('\\', true),
                '\\' => {
                    at += 1;
                    match next? {
                        '\n' => {}
                        escaped => self.push(escaped, false),
                    }
                }
                '`' if in_powershell => match next {
                    Some('\n') => at += 1,
                    Some('\r') if chars.get(at + 1) == Some(&'\n') => at += 2,
                    _ => return None,
                },
                '$' if in_powershell && self.word.is_none() && self.target.is_none() => {
                    if self.words.is_empty() {
                        let (name, text, next_at) = powershell::assignment(&chars, at)?;
                        self.variables.insert(name, text);
                        self.sets = true;
                        at = next_at;
                    } else {
                        let (text, next_at) = powershell::variable(&chars, at, &self.variables)?;
                        let text = text.to_owned();
                        self.quoted(&text);
                        at = next_at;
                    }
                }
                // What is in round brackets runs in a shell of its own, which leaves no folder behind.
                '`' | '$' | '{' | '}' | '(' | ')' => return None,
                '#' if self.word.is_none() => return None,
                ' ' | '\t' => self.end_word()?,
                // Before anything else it is a letter to one shell, and a line break to another.
                '\r' if matches!(next, None | Some('\n')) => self.end_word()?,
                '\n' | ';' => self.end_command(After::End)?,
                '|' => {
                    self.end_command(if next == Some('|') { After::Failure } else { After::Piped })?;
                    if matches!(next, Some('|' | '&')) {
                        at += 1;
                    }
                }
                '&' if next == Some('>') => {
                    at += if chars.get(at + 1) == Some(&'>') { 2 } else { 1 };
                    self.redirect(Target::Write)?;
                }
                '&' => {
                    self.end_command(if next == Some('&') { After::Success } else { After::Aside })?;
                    if next == Some('&') {
                        at += 1;
                    }
                }
                '<' | '>' => {
                    let (target, also) = match (c, next) {
                        ('<', Some('<' | '(' | '>')) | ('>', Some('(')) => return None,
                        (_, Some('&')) => (Target::Descriptor, 1),
                        ('<', _) => (Target::Read, 0),
                        (_, Some('>' | '|')) => (Target::Write, 1),
                        _ => (Target::Write, 0),
                    };
                    at += also;
                    self.redirect(target)?;
                }
                // Some shells part words at these, and some do not.
                _ if c == '\0' || c.is_whitespace() || in_powershell && powershell::is_other_dash(c) => return None,
                _ => self.push(c, true),
            }
        }
        self.end_command(After::End)?;
        Some(self.commands)
    }
}

/// Parses `line` using the given [`Shell`] syntax into its individual commands and `< file` input
/// redirections, or `None` when the line contains arbitrary subshells, unknown variable/brace
/// expansions, unsafe output redirections, or `UNTOLD` wrappers.
pub(super) fn parse_line_for(line: &str, shell: Shell) -> Option<Vec<ParsedCommand>> {
    if shell != Shell::Either {
        return Reading::new(shell).parse_line(line);
    }
    let posix = Reading::new(Shell::Posix).parse_line(line)?;
    let powershell = Reading::new(Shell::Pwsh).parse_line(line)?;
    let same =
        |(a, b): (&ParsedCommand, &ParsedCommand)| (a.after, &a.words, &a.reads) == (b.after, &b.words, &b.reads);
    // What fills in under POSIX does in PowerShell too.
    (posix.len() == powershell.len() && posix.iter().zip(&powershell).all(same)).then_some(powershell)
}

/// The commands a line runs under `shell`, each as its words, or None when the line does what its
/// words alone do not tell.
pub(super) fn commands_for(line: &str, shell: Shell) -> Option<Vec<Vec<String>>> {
    parse_line_for(line, shell).map(|parsed| parsed.into_iter().map(|cmd| cmd.words).collect())
}
