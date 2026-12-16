use std::path::Path;

use anyhow::{Context, Result, bail};
use hmac::{Hmac, Mac};
use iroh_relay::server::{Access, AccessControl, ClientRequest};
use sha2::{Digest, Sha256};

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let ha = Sha256::digest(a);
    let hb = Sha256::digest(b);
    ha.iter().zip(hb.iter()).fold(0u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

fn invite_tag(secret: &str, bucket: u64) -> Option<String> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).ok()?;
    mac.update(format!("icebow-relay-invite:{bucket}").as_bytes());
    let full = mac.finalize().into_bytes();
    Some(full[..16].iter().map(|b| format!("{b:02x}")).collect())
}

pub(crate) fn resolved(home: &Path) -> Result<String> {
    let env_token = std::env::var("ICEBOW_RELAY_TOKEN").ok();
    kept_or_env(home, env_token.as_deref())
}

fn validate_token(token: &str, source: &str) -> Result<()> {
    if token.is_empty() {
        bail!("{source} cannot be empty");
    }
    if token.starts_with("invite_") {
        bail!("{source} cannot start with `invite_`");
    }
    if !token.bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b'@' | b'/' | b':' | b'?' | b'#' | b'%')) {
        bail!(
            "{source} must contain only ASCII graphic characters without `@`, `/`, `:`, `?`, `#`, `%`, or whitespace"
        );
    }
    Ok(())
}

pub(crate) fn kept_or_env(home: &Path, env_token: Option<&str>) -> Result<String> {
    if let Some(raw) = env_token {
        let token = raw.trim();
        if !token.is_empty() {
            validate_token(token, "ICEBOW_RELAY_TOKEN")?;
            return Ok(token.to_owned());
        }
    }
    kept(home)
}

pub(crate) fn kept(home: &Path) -> Result<String> {
    let path = home.join("token");
    if let Ok(kept) = std::fs::read_to_string(&path) {
        let kept = kept.trim();
        if !kept.is_empty() {
            validate_token(kept, &format!("relay token in {}", path.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Ok(meta) = std::fs::metadata(home) {
                    let _ = std::fs::set_permissions(
                        home,
                        std::fs::Permissions::from_mode(meta.permissions().mode() & 0o700),
                    );
                }
                if let Ok(meta) = std::fs::metadata(&path) {
                    let _ = std::fs::set_permissions(
                        &path,
                        std::fs::Permissions::from_mode(meta.permissions().mode() & 0o600),
                    );
                }
            }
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
        if ct_eq(self.0.as_bytes(), brought.as_bytes()) {
            return true;
        }
        let now_secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        self.is_valid_invite(brought, now_secs)
    }

    fn is_valid_invite(&self, brought: &str, now_secs: u64) -> bool {
        let Some(rest) = brought.strip_prefix("invite_") else { return false };
        let Some((bucket_str, given_tag)) = rest.split_once('_') else { return false };
        let Ok(bucket) = bucket_str.parse::<u64>() else { return false };
        let now_bucket = now_secs / 300;
        if now_bucket.abs_diff(bucket) > 1 {
            return false;
        }
        let Some(expected) = invite_tag(&self.0, bucket) else { return false };
        ct_eq(expected.as_bytes(), given_tag.as_bytes())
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

        let tag_b10 = invite_tag("00112233445566778899aabbccddeeff", 10).unwrap();
        let invite = format!("invite_10_{tag_b10}");
        assert!(asked.is_valid_invite(&invite, 10 * 300));
        assert!(asked.is_valid_invite(&invite, 11 * 300 + 50));
        assert!(!asked.is_valid_invite(&invite, 12 * 300), "expired invite bucket must be rejected");
        assert!(!asked.is_valid_invite("invite_10_00000000000000000000000000000000", 10 * 300));
    }

    #[test]
    fn env_token_overrides_disk_and_rejects_invalid_values() {
        let home = std::env::temp_dir().join(format!("mf-relay-env-token-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        assert_eq!(kept_or_env(&home, Some("  my-fixed-token-123  ")).unwrap(), "my-fixed-token-123");
        assert!(!home.join("token").exists(), "env token should not need to write to disk");

        assert!(kept_or_env(&home, Some("bad@token")).is_err());
        assert!(kept_or_env(&home, Some("bad/token")).is_err());
        assert!(kept_or_env(&home, Some("bad:token")).is_err());
        assert!(kept_or_env(&home, Some("bad?token")).is_err());
        assert!(kept_or_env(&home, Some("bad#token")).is_err());
        assert!(kept_or_env(&home, Some("bad%20token")).is_err());
        assert!(kept_or_env(&home, Some("bad token")).is_err());
        assert!(kept_or_env(&home, Some("invite_10_abcd")).is_err());

        let fallback = kept_or_env(&home, Some("   ")).unwrap();
        assert_eq!(fallback.len(), 32);

        // Disk tokens must obey the exact same character and prefix validation rules.
        for bad in ["invite_99_deadbeef", "user:pass", "bad@disk", "bad/disk", "bad?disk", "bad#disk", "bad%25", "a b"]
        {
            std::fs::write(home.join("token"), bad).unwrap();
            assert!(kept(&home).is_err(), "disk token `{bad}` must be rejected");
        }
        std::fs::write(home.join("token"), "mounted-secret_token.1\n").unwrap();
        assert_eq!(kept(&home).unwrap(), "mounted-secret_token.1");
        let _ = std::fs::remove_dir_all(&home);
    }
}
