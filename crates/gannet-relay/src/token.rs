use std::path::Path;

use anyhow::{Context, Result};
use iroh_relay::server::{Access, AccessControl, ClientRequest};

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
    #[cfg(unix)]
    {
        use std::{
            io::Write,
            os::unix::fs::{OpenOptionsExt, PermissionsExt},
        };
        let _ = std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o700));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&path)
            .with_context(|| format!("could not write {}", path.display()))?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        file.write_all(token.as_bytes()).with_context(|| format!("could not write {}", path.display()))?;
    }
    #[cfg(not(unix))]
    {
        std::fs::write(&path, &token).with_context(|| format!("could not write {}", path.display()))?;
    }
    Ok(token)
}

pub(crate) struct Asked(String);

impl Asked {
    pub(crate) fn of(token: String) -> Self {
        Self(token)
    }

    fn is(&self, brought: &str) -> bool {
        let (ours, theirs) = (self.0.as_bytes(), brought.as_bytes());
        ours.len() == theirs.len() && ours.iter().zip(theirs).fold(0, |differs, (a, b)| differs | (a ^ b)) == 0
    }
}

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
