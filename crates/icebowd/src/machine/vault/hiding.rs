//! Knowing a secret by its looks or by the name it goes under, and taking it out of text that is kept,
//! shown or told on.

use std::borrow::Cow;

pub(crate) const REDACTED: &str = "[redacted]";

/// `raw` without the secrets it can be seen to hold: those known by their looks, and what is given to a
/// name such as `API_KEY=`, `"password": ""` or `--token`. For what one agent is told of what another
/// was, where hiding a little too much does no harm.
pub(crate) fn without_secrets(raw: &str) -> String {
    let raw = redact_inline_secrets(raw);
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let (mut copied, mut at) = (0, 0);
    while at < bytes.len() {
        let end = at + bytes[at..].iter().take_while(|byte| is_name_char(**byte)).count();
        if end == at {
            at += 1;
            continue;
        }
        let name = &raw[at..end];
        let env = name.bytes().any(|byte| byte.is_ascii_uppercase()) && name == name.to_ascii_uppercase();
        at = end;
        // `PWD` is the folder a shell is in, and `PASS: ` how tests say they went well.
        let spoken = name == "PWD" || (name.eq_ignore_ascii_case("pass") && raw[end..].starts_with(':'));
        if !spoken
            && is_secret_key(name, env)
            && let Some((from, to)) = value_after(&raw, name, end, env)
        {
            out.push_str(&raw[copied..from]);
            out.push_str(REDACTED);
            (copied, at) = (to, to);
        }
    }
    out.push_str(&raw[copied..]);
    out
}

fn is_name_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
}

/// Where the value lies that is given to `name`, which ends at `end`, if it may be a secret. In an
/// environment (`env`), in a command's options and right after a `=` that is any value; elsewhere one
/// without quotes needs a digit, so that a type or a word in a sentence stays.
fn value_after(raw: &str, name: &str, end: usize, env: bool) -> Option<(usize, usize)> {
    let blank = |from: usize| from + raw[from..].bytes().take_while(|byte| matches!(byte, b' ' | b'\t')).count();
    let option = name.starts_with("--");
    let named = end + quote_at(&raw[end..]).map_or(0, |(_, long)| long);
    let sign = blank(named);
    let from = match raw.as_bytes().get(sign) {
        Some(b'=' | b':') if !raw[sign + 1..].starts_with(['=', ':', '>', '/']) => blank(sign + 1),
        _ if option && sign > named => sign,
        _ => return None,
    };
    let value = &raw[from..];
    let code = |held: &str| held.len() >= 3 && held.bytes().all(|byte| byte.is_ascii_digit()) && is_code_key(name);
    if let Some((quote, long)) = quote_at(value) {
        let inside = &value[long..];
        let close = closing(inside, quote, long - 1);
        let held = &inside[..close];
        let hidden = code(held) || held.len() >= 4 && !held.starts_with(['$', '{', '<', '[']);
        return hidden.then_some((from + long, from + long + close));
    }
    let long = value
        .find(|one: char| {
            one.is_whitespace()
                || matches!(
                    one,
                    '"' | '\'' | '`' | '\u{201d}' | '\u{2019}' | ',' | ';' | '&' | '|' | ')' | '}' | ']' | '\\'
                )
        })
        .unwrap_or(value.len());
    let held = &value[..long];
    let given = env || option;
    let assigned = raw[end..].starts_with('=') && from == end + 1 && !held.contains('(') && !says_none(held);
    let may_be = if given || assigned {
        held.len() >= 4 && !held.starts_with(['$', '{', '<', '[', '-', '('])
    } else {
        held.len() >= 6 && held.bytes().all(is_token_char) && held.bytes().any(|byte| byte.is_ascii_digit())
    };
    (may_be || code(held)).then_some((from, from + long))
}

/// The quote `text` starts with and how long it is, with the backslashes it has where it is itself
/// within quotes, as in `"{\"password\": \"\"}"`.
fn quote_at(text: &str) -> Option<(char, usize)> {
    let slashes = text.bytes().take_while(|byte| *byte == b'\\').count();
    let quote = text[slashes..].chars().next().filter(|first| matches!(first, '"' | '\''))?;
    Some((quote, slashes + 1))
}

/// Where the text in a `quote` with `slashes` before it ends: at the next that has no more of them, or
/// else with the line, as what is kept may be cut.
fn closing(inside: &str, quote: char, slashes: usize) -> usize {
    let line = inside.find('\n').unwrap_or(inside.len());
    let ends = inside[..line].match_indices(quote).find_map(|(at, _)| {
        let before = inside[..at].bytes().rev().take_while(|byte| *byte == b'\\').count();
        (before <= slashes).then_some(at - before)
    });
    ends.unwrap_or(line)
}

/// Whether a value only says that there is none.
fn says_none(held: &str) -> bool {
    ["none", "null", "true", "false", "undefined"].iter().any(|none| held.eq_ignore_ascii_case(none))
}

/// Whether what goes under the name `key` is a code of a few digits.
fn is_code_key(key: &str) -> bool {
    let words = split_key_words(key);
    words.iter().any(|word| matches!(word.as_str(), "cvv" | "otp" | "totp" | "passcode" | "pincode"))
        || words.windows(2).any(|pair| pair[0] == "pin" && pair[1] == "code")
}

pub(crate) fn split_key_words(key: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut prev_lower = false;
    for ch in key.chars() {
        if !ch.is_ascii_alphanumeric() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            prev_lower = false;
            continue;
        }
        if ch.is_ascii_uppercase() && prev_lower && !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
        current.push(ch.to_ascii_lowercase());
        prev_lower = ch.is_ascii_lowercase();
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

pub(crate) fn is_secret_key(key: &str, in_env: bool) -> bool {
    let words = split_key_words(key);
    if words.is_empty() {
        return false;
    }
    if words.iter().any(|w| {
        matches!(
            w.as_str(),
            "password"
                | "passwords"
                | "passwd"
                | "pass"
                | "pwd"
                | "passphrase"
                | "passcode"
                | "pincode"
                | "otp"
                | "totp"
                | "cvv"
                | "secret"
                | "secrets"
                | "authorization"
                | "cookie"
                | "cookies"
                | "credential"
                | "credentials"
                | "bearer"
                | "jwt"
                | "apikey"
                | "apikeys"
                | "privatekey"
        )
    }) {
        return true;
    }
    if words.last().is_some_and(|w| w == "token") {
        return true;
    }
    if words.last().is_some_and(|w| w == "tokens") {
        let is_count_prefix = words.len() >= 2
            && matches!(
                words[words.len() - 2].as_str(),
                "max"
                    | "min"
                    | "input"
                    | "output"
                    | "prompt"
                    | "completion"
                    | "total"
                    | "cached"
                    | "cache"
                    | "reasoning"
                    | "thinking"
                    | "context"
                    | "budget"
                    | "used"
                    | "remaining"
                    | "num"
                    | "count"
            );
        if !is_count_prefix {
            return true;
        }
    }
    if in_env {
        let is_public_key = words.windows(2).any(|p| p[0] == "public" && p[1] == "key");
        if !is_public_key
            && words.last().is_some_and(|w| matches!(w.as_str(), "key" | "keys" | "auth" | "cred" | "creds"))
        {
            return true;
        }
    }
    words.windows(2).any(|pair| {
        matches!(
            (pair[0].as_str(), pair[1].as_str()),
            ("api", "key" | "keys")
                | ("private", "key" | "keys")
                | ("access", "key" | "keys")
                | ("secret", "key" | "keys")
                | ("auth", "key" | "keys" | "header")
                | ("signing", "key")
                | ("encryption", "key")
                | ("master", "key")
                | ("client", "key")
                | ("license", "key")
                | ("webhook", "key")
                | ("stripe", "key")
                | ("openai", "key")
                | ("anthropic", "key")
                | ("gemini", "key")
                | ("pin", "code")
                | ("set", "cookie")
        )
    })
}

fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+' | b'/' | b'=' | b'~')
}

fn is_base64_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=')
}

fn is_token_boundary(prev: Option<u8>) -> bool {
    prev.is_none_or(|b| !b.is_ascii_alphanumeric() && b != b'_')
}

fn ascii_eq_ignore_case_at(bytes: &[u8], pos: usize, needle: &[u8]) -> bool {
    bytes.get(pos..).and_then(|rest| rest.get(..needle.len())).is_some_and(|slice| slice.eq_ignore_ascii_case(needle))
}

fn find_pem_end(raw: &str, start: usize) -> usize {
    let rest = &raw[start..];
    if let Some(rel) = rest.find("-----END ") {
        let after = start + rel + "-----END ".len();
        if let Some(close) = raw[after..].find("-----") {
            return after + close + "-----".len();
        }
    }
    raw.len()
}

/// Checks whether a standalone string is strictly `Basic <base64>` (single base64 token of >= 12
/// chars with no extra words), avoiding false positives on English sentences starting with
/// `"Basic "`.
fn is_standalone_basic_auth(raw: &str) -> bool {
    let s = raw.trim();
    let Some(rest) = s
        .len()
        .checked_sub(6)
        .filter(|_| s.is_char_boundary(6) && s[..6].eq_ignore_ascii_case("basic "))
        .map(|_| s[6..].trim())
    else {
        return false;
    };
    rest.len() >= 12 && rest.bytes().all(is_base64_char)
}

/// Redacts inline secrets (`Bearer <token>`, `Authorization: Basic <base64>`, known API token
/// prefixes, PEM private key blocks, and `scheme://user:pass@host` URLs) inside arbitrary text.
pub(crate) fn redact_inline_secrets(raw: &str) -> Cow<'_, str> {
    if is_standalone_basic_auth(raw) {
        return Cow::Borrowed(REDACTED);
    }
    let bytes = raw.as_bytes();
    let len = bytes.len();
    let mut out = String::new();
    let mut copied = 0usize;
    let mut i = 0usize;

    while i < len {
        // 1. PEM private key blocks.
        if bytes[i] == b'-'
            && raw[i..].starts_with("-----BEGIN ")
            && raw[i..].lines().next().is_some_and(|line| line.trim_end().ends_with("PRIVATE KEY-----"))
        {
            let end = find_pem_end(raw, i);
            out.push_str(&raw[copied..i]);
            out.push_str(REDACTED);
            i = end;
            copied = end;
            continue;
        }

        // 2. Authorization: Basic <base64> (case-insensitive header).
        if is_token_boundary(i.checked_sub(1).map(|p| bytes[p])) && ascii_eq_ignore_case_at(bytes, i, b"authorization:")
        {
            let mut j = i + "authorization:".len();
            while j < len && matches!(bytes[j], b' ' | b'\t') {
                j += 1;
            }
            if ascii_eq_ignore_case_at(bytes, j, b"basic ") {
                let mut tok_start = j + 6;
                while tok_start < len && matches!(bytes[tok_start], b' ' | b'\t') {
                    tok_start += 1;
                }
                let mut tok_end = tok_start;
                while tok_end < len && is_base64_char(bytes[tok_end]) {
                    tok_end += 1;
                }
                if tok_end.saturating_sub(tok_start) >= 8 {
                    out.push_str(&raw[copied..tok_start]);
                    out.push_str(REDACTED);
                    i = tok_end;
                    copied = tok_end;
                    continue;
                }
            }
        }

        // 3. Bearer <token> anywhere (e.g. inside a shell command or header string).
        if is_token_boundary(i.checked_sub(1).map(|p| bytes[p])) && ascii_eq_ignore_case_at(bytes, i, b"bearer ") {
            let mut tok_start = i + 7;
            while tok_start < len && matches!(bytes[tok_start], b' ' | b'\t') {
                tok_start += 1;
            }
            let mut tok_end = tok_start;
            while tok_end < len && is_token_char(bytes[tok_end]) {
                tok_end += 1;
            }
            let tok = &bytes[tok_start..tok_end];
            let looks_like_token = tok.len() >= 12
                || (tok.len() >= 8 && tok.iter().any(|b| b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-' | b'+')));
            if looks_like_token {
                out.push_str(&raw[copied..tok_start]);
                out.push_str(REDACTED);
                i = tok_end;
                copied = tok_end;
                continue;
            }
        }

        // 4. URLs with embedded user:pass@ credentials (scheme://user:pass@host).
        if bytes[i] == b':' && bytes.get(i..).is_some_and(|rest| rest.starts_with(b"://")) {
            let cred_start = i + 3;
            let mut scan = cred_start;
            let mut colon_at = None;
            let mut at_sign = None;
            while scan < len && !matches!(bytes[scan], b'/' | b'?' | b'#' | b' ' | b'\t' | b'\n' | b'\r' | b'"' | b'\'')
            {
                if bytes[scan] == b':' && colon_at.is_none() {
                    colon_at = Some(scan);
                } else if bytes[scan] == b'@' {
                    at_sign = Some(scan);
                    break;
                }
                scan += 1;
            }
            if let (Some(colon), Some(at)) = (colon_at, at_sign)
                && colon > cred_start
                && at > colon + 1
            {
                out.push_str(&raw[copied..cred_start]);
                out.push_str(REDACTED);
                i = at;
                copied = at;
                continue;
            }
        }

        // 5. Known high-entropy token prefixes anywhere at a token boundary.
        if is_token_boundary(i.checked_sub(1).map(|p| bytes[p]))
            && let Some(tok_end) = match_known_secret_prefix(bytes, i)
        {
            out.push_str(&raw[copied..i]);
            out.push_str(REDACTED);
            i = tok_end;
            copied = tok_end;
            continue;
        }

        i += 1;
    }

    if copied == 0 {
        return Cow::Borrowed(raw);
    }
    out.push_str(&raw[copied..]);
    Cow::Owned(out)
}

fn match_known_secret_prefix(bytes: &[u8], start: usize) -> Option<usize> {
    const PREFIXES: &[(&[u8], usize)] = &[
        (b"github_pat_", 20),
        (b"ghp_", 16),
        (b"gho_", 16),
        (b"ghu_", 16),
        (b"ghs_", 16),
        (b"ghr_", 16),
        (b"glpat-", 16),
        (b"sk_live_", 16),
        (b"sk_test_", 16),
        (b"rk_live_", 16),
        (b"rk_test_", 16),
        (b"xoxb-", 16),
        (b"xoxp-", 16),
        (b"xoxa-", 16),
        (b"xoxr-", 16),
        (b"AIza", 20),
        (b"AKIA", 16),
        (b"sk-", 20),
    ];
    for &(prefix, min_len) in PREFIXES {
        if bytes.get(start..).is_some_and(|rest| rest.starts_with(prefix)) {
            let mut end = start + prefix.len();
            while end < bytes.len() && is_token_char(bytes[end]) {
                end += 1;
            }
            if end - start >= min_len {
                return Some(end);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_given_to_a_secret_name_is_taken_out() {
        for (raw, left) in [
            ("export DEPLOY_KEY=correcthorse && run", "export DEPLOY_KEY=[redacted] && run"),
            (
                "{\"password\": \"correct horse\", \"user\": \"ada\"}",
                "{\"password\": \"[redacted]\", \"user\": \"ada\"}",
            ),
            ("curl --token abcdefgh -v", "curl --token [redacted] -v"),
            ("client_secret: 9f8e7d6c5b", "client_secret: [redacted]"),
            ("my key is sk-abcdefghijklmnopqrstuv, keep it", "my key is [redacted], keep it"),
            ("DB_PASSWORD='p\u{e4}ss wort'\nPORT=8080", "DB_PASSWORD='[redacted]'\nPORT=8080"),
            ("password=correcthorse", "password=[redacted]"),
            ("GET /a?token=abcdefghi&page=2", "GET /a?token=[redacted]&page=2"),
            ("{\"cvv\": \"482\", \"cvv\": 482}", "{\"cvv\": \"[redacted]\", \"cvv\": [redacted]}"),
            ("pincode: 1234", "pincode: [redacted]"),
            (
                r#"curl -d "{\"password\":\"correct horse\",\"user\":\"ada\"}""#,
                r#"curl -d "{\"password\":\"[redacted]\",\"user\":\"ada\"}""#,
            ),
            (r#""password": "ab\"cd", "user": "ada""#, r#""password": "[redacted]", "user": "ada""#),
            ("\"password\": \"correct ho", "\"password\": \"[redacted]"),
        ] {
            assert_eq!(without_secrets(raw), left);
        }
    }

    #[test]
    fn code_and_sentences_that_only_speak_of_secrets_stay() {
        for raw in [
            "fn sign(password: String, token: &str) -> Token",
            "let token = self.next();",
            "The password: ask Ada. Tokens::new(), token == other",
            "API_KEY=$API_KEY PWD=/code/web max_tokens: 4096",
            "PASS: words_are_found_2 (12ms)",
            "connect(password=None, token=read_token(), pass: 128)",
            "\u{6f6e}\u{4f4d}\u{8868} token\u{ff1a}\u{66f4}\u{65b0}",
            "error[E0433]: cannot find `secret` in this scope",
        ] {
            assert_eq!(without_secrets(raw), raw);
        }
    }
}
