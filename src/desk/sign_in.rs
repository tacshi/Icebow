//! Browser sign-ins that come back to the app as an `icebow1://oauth/callback` link (on a phone,
//! or when the computer signing in is another one). The screen that started a sign-in waits for
//! its `state`; the link goes to it, so whatever happens next shows where the person is looking.

use crate::i18n::{tr_args_string, tr_string};
use std::collections::HashSet;

use nsh_core::prelude::*;

/// What a sign-in link brought back for the sign-in named `state`: the one-time code, or why the
/// provider gave none (`access_denied` when the person said no).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SignInLink {
    pub(crate) state: String,
    pub(crate) answer: Result<String, String>,
}

/// The sign-ins waiting for their link, and the last link that came for one of them.
#[derive(Clone, Copy)]
pub(crate) struct SignIns {
    waiting: Stored<HashSet<String>>,
    arrived: Signal<Option<SignInLink>>,
}

impl SignIns {
    pub(super) fn new() -> Self {
        Self { waiting: stored(HashSet::new()), arrived: signal(None) }
    }

    /// Waits for the link of the sign-in named `state`, until [`SignIns::take`] or
    /// [`SignIns::forget`].
    pub(crate) fn wait_for(self, state: &str) {
        self.waiting.with(|waiting| waiting.insert(state.to_owned()));
    }

    /// Stops waiting for `state`'s link, as when its sign-in is cancelled or its screen closes.
    pub(crate) fn forget(self, state: &str) {
        let _ = self.waiting.try_with(|waiting| waiting.remove(state));
    }

    /// Hands `link` to the sign-in waiting for it; `false` when none is.
    pub(super) fn arrive(self, link: SignInLink) -> bool {
        if !self.waiting.with(|waiting| waiting.contains(&link.state)) {
            return false;
        }
        self.arrived.set(Some(link));
        true
    }

    /// The answer the link brought for `state`, once, taken from the slot. Reading subscribes the
    /// caller to links arriving.
    pub(crate) fn take(self, state: &str) -> Option<Result<String, String>> {
        if !self.arrived.with(|arrived| arrived.as_ref().is_some_and(|link| link.state == state)) {
            return None;
        }
        let link = untracked(|| self.arrived.get())?;
        self.arrived.set(None);
        self.forget(state);
        Some(link.answer)
    }
}

/// Reads `icebow1://oauth/callback?state=…&code=…` (or `&error=…`); `None` for any other link and
/// for a callback without a `state`.
pub(super) fn parse(link: &str) -> Option<SignInLink> {
    let trimmed = link.trim();
    let lower = trimmed.to_ascii_lowercase();
    let prefix = ["icebow1://oauth/callback", "icebow://oauth/callback"].into_iter().find(|p| lower.starts_with(p))?;
    let rest = &trimmed[prefix.len()..];
    let query = rest.strip_prefix('?')?.split('#').next().unwrap_or_default();
    let (mut code, mut state, mut error) = (None, None, None);
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else { continue };
        let value = percent_decode_query(value);
        if value.is_empty() {
            continue;
        }
        match key {
            "code" => code = Some(value),
            "state" => state = Some(value),
            "error" => error = Some(value),
            _ => {}
        }
    }
    let answer = match (code, error) {
        (Some(code), None) => Ok(code),
        (_, Some(error)) => Err(error),
        (None, None) => Err("no_code".to_owned()),
    };
    Some(SignInLink { state: state?, answer })
}

/// What the person reads when a sign-in link came back without a code.
pub(crate) fn refused(error: &str) -> String {
    match error {
        "access_denied" => tr_string("app.desk_sign_in.sign_in_was_cancelled"),
        "no_code" => tr_string("app.desk_sign_in.the_browser_came_back_without_a_sign_in"),
        other => tr_args_string("app.desk_sign_in.sign_in_did_not_finish_error_try_again", &[("error", &other)]),
    }
}

fn percent_decode_query(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Some(val) =
                std::str::from_utf8(&bytes[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(val);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
