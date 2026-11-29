//! Who a relay serves: whoever brings its token. A relay with no such question is open to
//! anyone who learns its name, to carry whatever they like at its owner's cost.
//!
//! The token is not what keeps a host safe: a relay carries bytes it cannot read, between
//! machines that prove who they are to each other. It keeps strangers off the relay. A host is
//! told it with the relay's address, and its pairing codes pass it on to the devices it pairs.

use std::path::Path;

use anyhow::{Context, Result};
use iroh_relay::server::{Access, AccessControl, ClientRequest};

/// The relay's token, kept in `home` and made the first time it is asked for: 128 bits, in hex.
/// Deleting the file gives the relay a new one at its next start, and turns away everyone
/// until they are told it.
pub(crate) fn kept(home: &Path) -> Result<String> {
    let path = home.join("token");
    if let Ok(kept) = std::fs::read_to_string(&path) {
        let kept = kept.trim();
        if !kept.is_empty() {
            return Ok(kept.to_owned());
        }
    }
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|why| anyhow::anyhow!("the relay could not make a token: {why}"))?;
    let token: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    std::fs::create_dir_all(home).with_context(|| format!("could not make {}", home.display()))?;
    std::fs::write(&path, &token).with_context(|| format!("could not write {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(token)
}

/// The question a relay asks of everyone who connects: its token.
pub(crate) struct Asked(String);

impl Asked {
    pub(crate) fn of(token: String) -> Self {
        Self(token)
    }

    /// Whether `brought` is the token. Every byte is looked at whichever is the first to
    /// differ, so that how long the answer takes says nothing about how near a guess was.
    fn is(&self, brought: &str) -> bool {
        let (ours, theirs) = (self.0.as_bytes(), brought.as_bytes());
        ours.len() == theirs.len() && ours.iter().zip(theirs).fold(0, |differs, (a, b)| differs | (a ^ b)) == 0
    }
}

// What it asks for is not for a log.
impl std::fmt::Debug for Asked {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("a relay's token")
    }
}

impl AccessControl for Asked {
    async fn on_connect(&self, request: &ClientRequest) -> Access {
        match request.auth_token() {
            Some(brought) if self.is(&brought) => Access::Allow,
            _ => Access::Deny { reason: Some("This relay serves only who brings its token.".to_owned()) },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relay_makes_its_token_once_and_keeps_it() {
        let home = std::env::temp_dir().join(format!("mf-relay-token-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let made = kept(&home).unwrap();
        assert_eq!(made.len(), 32);
        assert!(made.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_eq!(kept(&home).unwrap(), made);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(home.join("token")).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // With the file gone, another: whoever had the old one is no longer served.
        std::fs::remove_file(home.join("token")).unwrap();
        assert_ne!(kept(&home).unwrap(), made);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn only_the_token_itself_is_the_token() {
        let asked = Asked::of("00112233445566778899aabbccddeeff".to_owned());
        assert!(asked.is("00112233445566778899aabbccddeeff"));
        assert!(!asked.is("00112233445566778899aabbccddeefe"));
        assert!(!asked.is("00112233445566778899aabbccddee"));
        assert!(!asked.is(""));
        assert_eq!(format!("{asked:?}"), "a relay's token");
    }
}
