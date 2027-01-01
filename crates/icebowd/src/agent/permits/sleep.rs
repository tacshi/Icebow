//! Detecting long foreground `sleep` commands in shell tool calls so the agent's main turn can be
//! interrupted and redirected to `watch_background` or `watch_pull_request`.

use serde_json::Value;

use super::line::{Shell, base_program_lower};
use crate::agent::shape;

/// Shortest foreground sleep (in seconds) that Icebow interrupts automatically on the main thread.
pub(crate) const MIN_INTERRUPT_SECS: u64 = 30;
const COMMAND_PREVIEW_CHARS: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DetectedSleep {
    pub(crate) secs: u64,
    pub(crate) command: String,
}

pub(crate) fn format_duration(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        let mins = secs / 60;
        let rem = secs % 60;
        if rem == 0 { format!("{mins}m") } else { format!("{mins}m {rem}s") }
    } else {
        let hours = secs / 3600;
        let mins = (secs % 3600) / 60;
        if mins == 0 { format!("{hours}h") } else { format!("{hours}h {mins}m") }
    }
}

fn preview_command(command: &str) -> String {
    let one_line = command.split_whitespace().collect::<Vec<_>>().join(" ");
    match one_line.char_indices().nth(COMMAND_PREVIEW_CHARS) {
        Some((cut, _)) => format!("{}\u{2026}", one_line[..cut].trim_end()),
        None => one_line,
    }
}

pub(crate) fn interrupt_prompt(detected: &DetectedSleep) -> String {
    format!(
        "This is Icebow: I interrupted `{}` as soon as it started because it contains a long \
         foreground sleep ({}), which blocks the main turn and keeps you from hearing the person. \
         Parts of that command may have already run or been cut off partway — check the current \
         state before re-running anything with side effects. Do not run long foreground `sleep` \
         commands in the main turn; use `watch_background` (or `watch_pull_request` for PR CI) so \
         Icebow wakes you when work finishes and leaves the session responsive. Continue from here \
         without sleeping in the foreground.",
        preview_command(&detected.command),
        format_duration(detected.secs),
    )
}

fn is_background_call(call: &Value) -> bool {
    for container in [call, &call["rawInput"], &call["args"], &call["_meta"]] {
        if ["run_in_background", "runInBackground", "background", "IsDaemon", "is_daemon"]
            .iter()
            .any(|key| container[key] == true)
        {
            return true;
        }
    }
    false
}

fn command_from_array(items: &[Value]) -> Option<String> {
    let words: Vec<&str> = items.iter().filter_map(Value::as_str).collect();
    if words.is_empty() {
        return None;
    }
    let first = base_program_lower(words[0]);
    if matches!(first.as_str(), "sh" | "bash" | "zsh" | "dash" | "fish" | "ksh" | "pwsh" | "powershell" | "cmd") {
        for (idx, word) in words.iter().enumerate().skip(1) {
            let lower = word.to_ascii_lowercase();
            let takes_script = matches!(lower.as_str(), "-c" | "-lc" | "-cl" | "/c" | "-command");
            if takes_script && let Some(script) = words.get(idx + 1) {
                let trimmed = script.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_owned());
                }
            }
        }
    }
    Some(words.join(" "))
}

fn extract_shell_command(call: &Value) -> Option<String> {
    if matches!(call["status"].as_str(), Some("completed" | "failed")) || call["_meta"]["terminal_exit"].is_object() {
        return None;
    }
    if is_background_call(call) {
        return None;
    }
    let kind = call["kind"].as_str().unwrap_or_default();
    let name = call["name"].as_str().or_else(|| call["_meta"]["claudeCode"]["toolName"].as_str()).unwrap_or_default();
    let title = call["title"].as_str().unwrap_or_default();
    if shape::is_mcp_call(call, name, title) {
        return None;
    }
    let is_exec = kind == "execute"
        || (kind.is_empty()
            && matches!(name, "run_command" | "Bash" | "bash" | "shell" | "terminal" | "execute_command"));
    if !is_exec {
        return None;
    }
    for container in [&call["rawInput"], &call["args"]] {
        for key in ["command", "CommandLine", "cmd", "shell_command", "shellCommand", "script"] {
            if let Some(cmd) = container[key].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                return Some(cmd.to_owned());
            }
            if let Some(arr) = container[key].as_array()
                && let Some(cmd) = command_from_array(arr)
            {
                return Some(cmd);
            }
        }
        if let Some(arr) = container["argv"].as_array()
            && let Some(cmd) = command_from_array(arr)
        {
            return Some(cmd);
        }
    }
    None
}

/// Detects a foreground shell command invoking a long `sleep` (>= [`MIN_INTERRUPT_SECS`]).
pub(crate) fn detect_long_foreground_sleep(call: &Value, shell: Shell) -> Option<DetectedSleep> {
    let command = extract_shell_command(call)?;
    let secs = foreground_sleep_secs(&command, shell)?;
    (secs >= MIN_INTERRUPT_SECS).then_some(DetectedSleep { secs, command })
}

#[derive(Debug)]
struct Statement {
    words: Vec<String>,
    background: bool,
    /// The function it is the body of, which runs only when it is called.
    of: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GroupKind {
    Paren,
    Brace,
    Loop,
    If,
}

#[derive(Debug, Clone)]
struct GroupFrame {
    kind: GroupKind,
    saved_and_or_start: usize,
    background_body: bool,
    defines: Option<String>,
}

fn is_env_assignment(word: &str) -> bool {
    let Some((lhs, _)) = word.split_once('=') else { return false };
    !lhs.is_empty()
        && (lhs.as_bytes()[0].is_ascii_alphabetic() || lhs.as_bytes()[0] == b'_')
        && lhs.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn at_command_start(words: &[String]) -> bool {
    words.iter().all(|w| matches!(w.to_ascii_lowercase().as_str(), "then" | "do" | "else" | "elif" | "!" | "time"))
}

fn is_powershell_background_launcher(words: &[String]) -> bool {
    words
        .iter()
        .rev()
        .find(|w| !w.starts_with('-'))
        .is_some_and(|w| matches!(base_program_lower(w).as_str(), "start-job" | "start-threadjob" | "sajb"))
}

fn pop_group(group_stack: &mut Vec<GroupFrame>, kind: GroupKind, and_or_start: &mut usize) {
    if let Some(pos) = group_stack.iter().rposition(|frame| frame.kind == kind) {
        *and_or_start = group_stack[pos].saved_and_or_start;
        group_stack.truncate(pos);
    }
}

struct ParserState {
    shell: Shell,
    statements: Vec<Statement>,
    words: Vec<String>,
    current: String,
    in_word: bool,
    word_was_quoted: bool,
    pending_heredocs: Vec<(String, bool)>,
    expecting_heredoc_delim: Option<bool>,
    expecting_redirect_target: bool,
    and_or_start: usize,
    group_stack: Vec<GroupFrame>,
    /// A function named and not begun yet, as after `poll()`.
    defining: Option<String>,
}

impl ParserState {
    fn new(shell: Shell) -> Self {
        Self {
            shell,
            statements: Vec::new(),
            words: Vec::new(),
            current: String::new(),
            in_word: false,
            word_was_quoted: false,
            pending_heredocs: Vec::new(),
            expecting_heredoc_delim: None,
            expecting_redirect_target: false,
            and_or_start: 0,
            group_stack: Vec::new(),
            defining: None,
        }
    }

    fn begin_group(&mut self, kind: GroupKind, background_body: bool) {
        let defines = if matches!(kind, GroupKind::Paren | GroupKind::Brace) { self.defining.take() } else { None };
        self.group_stack.push(GroupFrame { kind, saved_and_or_start: self.and_or_start, background_body, defines });
    }

    /// The name a function goes by, when the words so far are no more than that.
    fn named_function(&mut self, parens: bool) -> Option<String> {
        if self.shell == Shell::Pwsh {
            return None;
        }
        let name = match self.words.as_slice() {
            [name] if parens => name.clone(),
            [function, name] if function == "function" => name.clone(),
            _ => return None,
        };
        self.words.clear();
        Some(name)
    }

    fn in_background_body(&self) -> bool {
        self.group_stack.iter().any(|frame| frame.background_body)
    }

    fn flush_word(&mut self) {
        if !self.in_word {
            return;
        }
        let word = std::mem::take(&mut self.current);
        let quoted = self.word_was_quoted;
        self.in_word = false;
        self.word_was_quoted = false;
        if let Some(strip_tabs) = self.expecting_heredoc_delim.take() {
            if !word.is_empty() {
                self.pending_heredocs.push((word, strip_tabs));
            }
            return;
        }
        if self.expecting_redirect_target {
            self.expecting_redirect_target = false;
            return;
        }
        if self.shell != Shell::Pwsh && !quoted && at_command_start(&self.words) {
            match word.as_str() {
                "while" | "until" | "for" => {
                    self.begin_group(GroupKind::Loop, false);
                    self.words.push(word);
                    return;
                }
                "if" => {
                    self.begin_group(GroupKind::If, false);
                    self.words.push(word);
                    return;
                }
                "done" => {
                    self.flush_stmt();
                    pop_group(&mut self.group_stack, GroupKind::Loop, &mut self.and_or_start);
                    return;
                }
                "fi" => {
                    self.flush_stmt();
                    pop_group(&mut self.group_stack, GroupKind::If, &mut self.and_or_start);
                    return;
                }
                _ => {}
            }
        }
        self.words.push(word);
    }

    fn flush_stmt(&mut self) {
        if !self.words.is_empty() {
            let background = self.in_background_body();
            let of = self.group_stack.iter().rev().find_map(|frame| frame.defines.clone());
            self.statements.push(Statement { words: std::mem::take(&mut self.words), background, of });
        }
    }

    fn end_list(&mut self, background: bool) {
        self.flush_word();
        self.flush_stmt();
        self.expecting_redirect_target = false;
        if background {
            let start = self.and_or_start.min(self.statements.len());
            for stmt in &mut self.statements[start..] {
                stmt.background = true;
            }
        }
        self.and_or_start = self.statements.len();
    }

    fn continue_and_or(&mut self) {
        self.flush_word();
        self.flush_stmt();
        self.expecting_redirect_target = false;
    }

    fn split(line: &str, shell: Shell) -> Vec<Statement> {
        let chars: Vec<char> = line.chars().collect();
        let mut p = Self::new(shell);
        let mut i = 0;

        while i < chars.len() {
            let c = chars[i];
            let next = chars.get(i + 1).copied();
            match c {
                '@' if shell == Shell::Pwsh && !p.in_word && matches!(next, Some('\'' | '"')) => {
                    let quote = next.unwrap();
                    i += 2;
                    while i < chars.len() && chars[i] != '\n' {
                        i += 1;
                    }
                    if i < chars.len() {
                        i += 1;
                    }
                    while i < chars.len() {
                        let start = i;
                        while i < chars.len() && chars[i] != '\n' {
                            i += 1;
                        }
                        let end = if i > start && chars[i - 1] == '\r' { i - 1 } else { i };
                        let closed = end - start == 2 && chars[start] == quote && chars[start + 1] == '@';
                        if i < chars.len() {
                            i += 1;
                        }
                        if closed {
                            break;
                        }
                    }
                    p.in_word = true;
                    p.word_was_quoted = true;
                }
                '\'' => {
                    p.in_word = true;
                    p.word_was_quoted = true;
                    i += 1;
                    while i < chars.len() {
                        if chars[i] == '\'' {
                            if shell == Shell::Pwsh && chars.get(i + 1) == Some(&'\'') {
                                p.current.push('\'');
                                i += 2;
                            } else {
                                i += 1;
                                break;
                            }
                        } else {
                            p.current.push(chars[i]);
                            i += 1;
                        }
                    }
                }
                '"' => {
                    p.in_word = true;
                    p.word_was_quoted = true;
                    i += 1;
                    while i < chars.len() {
                        match chars[i] {
                            '"' => {
                                if shell == Shell::Pwsh && chars.get(i + 1) == Some(&'"') {
                                    p.current.push('"');
                                    i += 2;
                                } else {
                                    i += 1;
                                    break;
                                }
                            }
                            '\\' if shell != Shell::Pwsh => {
                                if let Some(&esc) = chars.get(i + 1) {
                                    p.current.push(esc);
                                    i += 2;
                                } else {
                                    i += 1;
                                }
                            }
                            '`' if shell == Shell::Pwsh => {
                                if let Some(&esc) = chars.get(i + 1) {
                                    p.current.push(esc);
                                    i += 2;
                                } else {
                                    i += 1;
                                }
                            }
                            other => {
                                p.current.push(other);
                                i += 1;
                            }
                        }
                    }
                }
                '\\' if shell != Shell::Pwsh => {
                    p.in_word = true;
                    p.word_was_quoted = true;
                    if let Some(esc) = next {
                        if esc != '\n' {
                            p.current.push(esc);
                        }
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                '#' if !p.in_word => {
                    while i < chars.len() && chars[i] != '\n' {
                        i += 1;
                    }
                }
                ' ' | '\t' | '\r' => {
                    p.flush_word();
                    i += 1;
                }
                '\n' => {
                    p.end_list(false);
                    i += 1;
                    if !p.pending_heredocs.is_empty() {
                        let heredocs = std::mem::take(&mut p.pending_heredocs);
                        for (delim, strip_tabs) in heredocs {
                            let delim_chars: Vec<char> = delim.chars().collect();
                            while i < chars.len() {
                                let start = i;
                                while i < chars.len() && chars[i] != '\n' {
                                    i += 1;
                                }
                                let mut end = i;
                                if end > start && chars[end - 1] == '\r' {
                                    end -= 1;
                                }
                                let mut slice = &chars[start..end];
                                if strip_tabs {
                                    let tabs = slice.iter().take_while(|&&ch| ch == '\t').count();
                                    slice = &slice[tabs..];
                                }
                                if i < chars.len() {
                                    i += 1;
                                }
                                if slice == delim_chars.as_slice() {
                                    break;
                                }
                            }
                        }
                    }
                }
                ';' => {
                    p.end_list(false);
                    i += 1;
                }
                '(' => {
                    p.flush_word();
                    let closes = chars[i + 1..].iter().position(|c| !matches!(c, ' ' | '\t')).map(|at| i + 1 + at);
                    if let Some(close) = closes.filter(|at| chars[*at] == ')')
                        && let Some(name) = p.named_function(true)
                    {
                        p.defining = Some(name);
                        i = close + 1;
                        continue;
                    }
                    p.flush_stmt();
                    p.expecting_redirect_target = false;
                    p.begin_group(GroupKind::Paren, false);
                    p.and_or_start = p.statements.len();
                    i += 1;
                }
                ')' => {
                    p.flush_word();
                    p.flush_stmt();
                    p.expecting_redirect_target = false;
                    pop_group(&mut p.group_stack, GroupKind::Paren, &mut p.and_or_start);
                    i += 1;
                }
                '{' if (shell == Shell::Pwsh && !p.in_word)
                    || (shell != Shell::Pwsh
                        && !p.in_word
                        && (at_command_start(&p.words) || p.words.first().is_some_and(|word| word == "function"))) =>
                {
                    if let Some(name) = p.named_function(false) {
                        p.defining = Some(name);
                    }
                    let bg_body = shell == Shell::Pwsh && is_powershell_background_launcher(&p.words);
                    p.flush_word();
                    p.flush_stmt();
                    p.expecting_redirect_target = false;
                    p.begin_group(GroupKind::Brace, bg_body);
                    p.and_or_start = p.statements.len();
                    i += 1;
                }
                '}' if !p.in_word && p.group_stack.iter().any(|frame| frame.kind == GroupKind::Brace) => {
                    p.flush_word();
                    p.flush_stmt();
                    p.expecting_redirect_target = false;
                    pop_group(&mut p.group_stack, GroupKind::Brace, &mut p.and_or_start);
                    i += 1;
                }
                '|' => {
                    p.continue_and_or();
                    i += if matches!(next, Some('|' | '&')) { 2 } else { 1 };
                }
                '&' => {
                    p.flush_word();
                    match next {
                        Some('&') => {
                            p.continue_and_or();
                            i += 2;
                        }
                        Some('>') => {
                            p.expecting_redirect_target = true;
                            i += if chars.get(i + 2) == Some(&'>') { 3 } else { 2 };
                        }
                        _ => {
                            p.end_list(true);
                            i += 1;
                        }
                    }
                }
                '<' | '>' => {
                    let is_fd_prefix = p.in_word && p.current.chars().all(|ch| ch.is_ascii_digit());
                    if is_fd_prefix {
                        p.current.clear();
                        p.in_word = false;
                        p.word_was_quoted = false;
                    } else {
                        p.flush_word();
                    }
                    if c == '<' && next == Some('<') {
                        if chars.get(i + 2) == Some(&'<') {
                            p.expecting_redirect_target = true;
                            i += 3;
                        } else if chars.get(i + 2) == Some(&'-') {
                            p.expecting_heredoc_delim = Some(true);
                            i += 3;
                        } else {
                            p.expecting_heredoc_delim = Some(false);
                            i += 2;
                        }
                    } else if matches!(next, Some('&' | '>' | '|')) {
                        i += 2;
                        if next == Some('&') {
                            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '-') {
                                i += 1;
                            }
                        } else {
                            p.expecting_redirect_target = true;
                        }
                    } else {
                        p.expecting_redirect_target = true;
                        i += 1;
                    }
                }
                other => {
                    p.in_word = true;
                    p.current.push(other);
                    i += 1;
                }
            }
        }
        p.end_list(false);
        p.statements
    }
}

fn split_statements(line: &str, shell: Shell) -> Vec<Statement> {
    ParserState::split(line, shell)
}

fn parse_posix_duration_secs(arg: &str) -> Option<f64> {
    let trimmed = arg.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.eq_ignore_ascii_case("infinity") || trimmed.eq_ignore_ascii_case("inf") {
        return Some(f64::INFINITY);
    }
    let (num, mult) = match trimmed.as_bytes().last().copied() {
        Some(b's' | b'S') => (&trimmed[..trimmed.len() - 1], 1.0),
        Some(b'm' | b'M') => (&trimmed[..trimmed.len() - 1], 60.0),
        Some(b'h' | b'H') => (&trimmed[..trimmed.len() - 1], 3600.0),
        Some(b'd' | b'D') => (&trimmed[..trimmed.len() - 1], 86400.0),
        _ => (trimmed, 1.0),
    };
    let val: f64 = num.parse().ok()?;
    (val.is_finite() && val >= 0.0).then_some(val * mult)
}

fn nested_shell_script<'a>(program: &str, args: &'a [String]) -> Option<(Shell, &'a str)> {
    let child_shell = match program {
        "sh" | "bash" | "zsh" | "dash" | "fish" | "ksh" => Shell::Posix,
        "pwsh" | "powershell" | "cmd" => Shell::Pwsh,
        _ => return None,
    };
    for (idx, word) in args.iter().enumerate() {
        let lower = word.to_ascii_lowercase();
        let takes_script =
            matches!(lower.as_str(), "-c" | "-lc" | "-cl" | "-ec" | "-ce" | "-xc" | "-cx" | "/c" | "-command");
        if takes_script && let Some(script) = args.get(idx + 1).map(|s| s.trim()).filter(|s| !s.is_empty()) {
            return Some((child_shell, script));
        }
    }
    None
}

/// The longest sleep `words` come to, among `all` of whose functions it may call one.
fn sleep_duration_of_statement(words: &[String], all: &[Statement], depth: u8) -> Option<u64> {
    let mut i = 0;
    while i < words.len() {
        let w = words[i].as_str();
        if is_env_assignment(w) {
            i += 1;
            continue;
        }
        let lower = w.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "if" | "then"
                | "elif"
                | "else"
                | "while"
                | "until"
                | "do"
                | "!"
                | "time"
                | "command"
                | "builtin"
                | "exec"
                | "nohup"
        ) {
            i += 1;
            continue;
        }
        if lower == "env" {
            i += 1;
            while i < words.len() {
                let arg = words[i].as_str();
                if is_env_assignment(arg) {
                    i += 1;
                } else if arg == "-u" {
                    i += 2;
                } else if arg.starts_with('-') {
                    i += 1;
                } else {
                    break;
                }
            }
            continue;
        }
        if matches!(lower.as_str(), "nice" | "caffeinate") {
            i += 1;
            while i < words.len() && words[i].starts_with('-') {
                let takes_val = matches!(words[i].as_str(), "-n" | "-t" | "-w");
                i += if takes_val { 2 } else { 1 };
            }
            continue;
        }
        break;
    }
    let prog = words.get(i)?;
    let args = &words[i + 1..];
    let prog_lower = base_program_lower(prog);
    match prog_lower.as_str() {
        "sleep" => {
            let mut total = 0.0;
            let mut parsed_any = false;
            let mut j = 0;
            if args.first().map(String::as_str) == Some("--") {
                j = 1;
            }
            while let Some(arg) = args.get(j) {
                let Some(secs) = parse_posix_duration_secs(arg) else {
                    break;
                };
                if secs.is_infinite() {
                    return Some(u64::MAX);
                }
                total += secs;
                parsed_any = true;
                j += 1;
            }
            parsed_any.then_some(total.floor() as u64)
        }
        "start-sleep" => {
            let mut j = 0;
            while let Some(arg) = args.get(j) {
                let lower = arg.to_ascii_lowercase();
                if matches!(lower.as_str(), "-s" | "-sec" | "-seconds") {
                    let secs = args.get(j + 1)?.parse::<f64>().ok()?;
                    return (secs.is_finite() && secs >= 0.0).then_some(secs.floor() as u64);
                }
                if matches!(lower.as_str(), "-m" | "-ms" | "-milliseconds") {
                    let ms = args.get(j + 1)?.parse::<f64>().ok()?;
                    return (ms.is_finite() && ms >= 0.0).then_some((ms / 1000.0).floor() as u64);
                }
                if !arg.starts_with('-') {
                    let secs = arg.parse::<f64>().ok()?;
                    return (secs.is_finite() && secs >= 0.0).then_some(secs.floor() as u64);
                }
                j += 1;
            }
            None
        }
        "timeout" => {
            for (j, arg) in args.iter().enumerate() {
                let lower = arg.to_ascii_lowercase();
                if lower == "/t" {
                    let raw = args.get(j + 1)?;
                    return raw.parse::<i64>().ok().filter(|&v| v > 0).map(|v| v as u64);
                }
                if let Some(rest) = lower.strip_prefix("/t:") {
                    return rest.parse::<i64>().ok().filter(|&v| v > 0).map(|v| v as u64);
                }
            }
            None
        }
        _ if depth >= 3 => None,
        _ if all.iter().any(|stmt| stmt.of.as_ref() == Some(prog)) => longest_sleep(all, Some(prog), depth + 1),
        other => {
            let (child_shell, script) = nested_shell_script(other, args)?;
            foreground_sleep_secs_depth(script, child_shell, depth + 1)
        }
    }
}

/// The longest sleep in the foreground of the body of the function called `of`, or of none.
fn longest_sleep(all: &[Statement], of: Option<&String>, depth: u8) -> Option<u64> {
    all.iter()
        .filter(|stmt| !stmt.background && stmt.of.as_ref() == of)
        .filter_map(|stmt| sleep_duration_of_statement(&stmt.words, all, depth))
        .max()
}

fn foreground_sleep_secs_depth(line: &str, shell: Shell, depth: u8) -> Option<u64> {
    longest_sleep(&split_statements(line, shell), None, depth)
}

/// Returns the longest foreground sleep duration (in seconds) invoked directly in `line`.
pub(crate) fn foreground_sleep_secs(line: &str, shell: Shell) -> Option<u64> {
    foreground_sleep_secs_depth(line, shell, 0)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn detects_w_hyk8wh_and_other_long_foreground_sleeps() {
        let actual = "cd /Users/shibang/.icebow/worktrees/w-hyk8wh/Icebow; sleep 420; gh pr checks 849 2>&1 | head -30";
        assert_eq!(foreground_sleep_secs(actual, Shell::Posix), Some(420));
        assert_eq!(foreground_sleep_secs("sleep 30", Shell::Posix), Some(30));
        assert_eq!(foreground_sleep_secs("/bin/sleep 5m", Shell::Posix), Some(300));
        assert_eq!(foreground_sleep_secs("env FOO=1 sleep 1m 30s", Shell::Posix), Some(90));
        assert_eq!(foreground_sleep_secs("while true; do sleep 60; gh pr checks 849; done", Shell::Posix), Some(60));
        assert_eq!(foreground_sleep_secs("while sleep 60; do date; done", Shell::Posix), Some(60));
        assert_eq!(foreground_sleep_secs("until sleep 45; do echo wait; done", Shell::Posix), Some(45));
        assert_eq!(foreground_sleep_secs("bash -c 'sleep 420'", Shell::Posix), Some(420));
        assert_eq!(foreground_sleep_secs("sh -lc 'cd /tmp && sleep 90 && gh pr checks'", Shell::Posix), Some(90));
        assert_eq!(foreground_sleep_secs("pwsh -Command 'Start-Sleep -Seconds 75'", Shell::Posix), Some(75));
        assert_eq!(foreground_sleep_secs("sleep 60; echo done &", Shell::Posix), Some(60));
        assert_eq!(foreground_sleep_secs("(sleep 300; echo done); echo hi &", Shell::Posix), Some(300));
        assert_eq!(foreground_sleep_secs("> /tmp/out sleep 45", Shell::Posix), Some(45));
        assert_eq!(foreground_sleep_secs("echo ${FOO:-bar}; sleep 60", Shell::Posix), Some(60));
        assert_eq!(foreground_sleep_secs("Start-Sleep -Seconds 120", Shell::Pwsh), Some(120));
        assert_eq!(foreground_sleep_secs("Start-Sleep -Milliseconds 45000", Shell::Pwsh), Some(45));
        assert_eq!(foreground_sleep_secs("timeout /t 90 /nobreak", Shell::Pwsh), Some(90));
        assert_eq!(foreground_sleep_secs("poll() { sleep 60; check; }; poll", Shell::Posix), Some(60));
        assert_eq!(foreground_sleep_secs("poll() { sleep 60; }; for i in 1 2; do poll; done", Shell::Posix), Some(60));
    }

    #[test]
    fn ignores_short_background_quoted_heredoc_and_posix_timeout_commands() {
        let short = json!({
            "kind": "execute",
            "status": "in_progress",
            "rawInput": { "command": "sleep 5; curl http://localhost:3000" }
        });
        assert_eq!(detect_long_foreground_sleep(&short, Shell::Posix), None);

        let bg_flag = json!({
            "kind": "execute",
            "status": "in_progress",
            "rawInput": { "command": "sleep 420; gh pr checks 849", "run_in_background": true }
        });
        assert_eq!(detect_long_foreground_sleep(&bg_flag, Shell::Posix), None);

        let completed = json!({
            "kind": "execute",
            "status": "completed",
            "rawInput": { "command": "sleep 420" }
        });
        assert_eq!(detect_long_foreground_sleep(&completed, Shell::Posix), None);

        let mcp_watch = json!({
            "kind": "execute",
            "name": "mcp__icebow__watch_background",
            "status": "in_progress",
            "rawInput": { "command": "sleep 420; gh pr checks 849" },
            "_meta": { "is_mcp_tool_call": true }
        });
        assert_eq!(detect_long_foreground_sleep(&mcp_watch, Shell::Posix), None);

        for ignored in [
            "sleep 300 &",
            "nohup sleep 300 >/dev/null 2>&1 &",
            "(sleep 300; echo done) &",
            "(cd /tmp; sleep 300; echo done) >/dev/null 2>&1 &",
            "{ sleep 300; echo done; } &",
            "sleep 60 && open http://localhost:3000 &",
            "sleep 60 || echo fail &",
            "sleep 60 | cat &",
            "cd /tmp; sleep 60 && open http://localhost:3000 &",
            "while true; do sleep 60; date; done &",
            "while true; do sleep 60; date; done >/dev/null 2>&1 &",
            "while sleep 60; do date; done &",
            "until test -f /tmp/ok; do sleep 60; done &",
            "for i in 1 2; do sleep 60; done &",
            "if true; then sleep 60; fi &",
            "if true; then while true; do sleep 60; done; fi &",
            "bash -c 'sleep 420' &",
            "bash -c 'sleep 420 &'",
            "for sleep in 60 120; do echo $sleep; done",
            "rg \"sleep 420\" crates/",
            "git commit -m 'interrupt sleep 420'",
            "echo \"sleep 420\"",
            "# sleep 420\ngit status",
            "cat <<'EOF'\nsleep 420\nEOF",
            "until grep -q Done /tmp/sim.log; do sleep 3; done",
            "timeout 120 cargo test -p icebowd",
            "poll() { sleep 60; gh pr checks; }; poll &",
            "function poll { sleep 60; }; poll &",
            "poll() {\n  sleep 60\n}\npoll &",
            "poll() { sleep 60; }; echo ready",
            "./脚本.sh",
            "é.py --all",
            "脚本",
        ] {
            let call = json!({ "kind": "execute", "status": "in_progress", "rawInput": { "command": ignored } });
            assert_eq!(detect_long_foreground_sleep(&call, Shell::Posix), None, "must not interrupt: {ignored}");
        }

        let ps_bg = json!({
            "kind": "execute",
            "status": "in_progress",
            "rawInput": { "command": "Start-Job { Start-Sleep -Seconds 120 }" }
        });
        assert_eq!(detect_long_foreground_sleep(&ps_bg, Shell::Pwsh), None);
    }

    #[test]
    fn unwraps_shell_argv_arrays_formats_durations_and_warns_about_partial_execution() {
        let argv = json!({
            "kind": "execute",
            "status": "in_progress",
            "rawInput": { "command": ["/bin/zsh", "-lc", "git commit -m fix && git push && sleep 60 && gh pr checks"] }
        });
        let detected = detect_long_foreground_sleep(&argv, Shell::Posix).expect("detects argv sleep");
        assert_eq!(detected.secs, 60);
        let prompt = interrupt_prompt(&detected);
        assert!(prompt.contains("may have already run"), "{prompt}");
        assert!(prompt.contains("check the current state before re-running"), "{prompt}");
        assert!(prompt.contains("watch_background"), "{prompt}");
        assert_eq!(format_duration(420), "7m");
        assert_eq!(format_duration(90), "1m 30s");
        assert_eq!(format_duration(45), "45s");
    }
}
