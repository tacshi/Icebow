//! Cross-device LWW sync snapshot (`SharedConfig`) for portable user instructions.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{ConnectionStatus, ForgeKind};

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// Synced LWW state of one changeable Icebow instruction piece.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SyncedPiece {
    /// Milliseconds since Unix epoch when this piece was last changed. `0` means untouched default.
    #[serde(default)]
    pub updated_ms: u64,
    /// The person's replacement words, or `None` when using Icebow's words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yours: Option<String>,
    /// Icebow's words at the time `yours` was written (used for `moved` detection).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub from: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
}

/// Synced LWW text value (used for the person's own global instructions).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SyncedText {
    /// Milliseconds since Unix epoch when this text was last changed. `0` means untouched default.
    #[serde(default)]
    pub updated_ms: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
}

fn is_default_synced_text(v: &SyncedText) -> bool {
    v.updated_ms == 0 && v.text.is_empty()
}

/// Synced non-secret LWW metadata for one code forge connection (keyed by normalized host).
/// Token values never enter `SharedConfig`; they sync separately between host Keychain vaults.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SyncedForge {
    #[serde(default)]
    pub updated_ms: u64,
    #[serde(default)]
    pub kind: ForgeKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub account: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_secret: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub secret_version: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
}

/// Synced non-secret LWW metadata for one OAuth 2.0 client app (keyed by provider id).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SyncedOAuthApp {
    #[serde(default)]
    pub updated_ms: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub authorize_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token_url: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_secret: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub secret_version: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
}

/// Synced non-secret LWW metadata for one connected OAuth account (keyed by account id).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SyncedConnection {
    #[serde(default)]
    pub updated_ms: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub status: ConnectionStatus,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub expires_at_ms: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub secret_version: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
}

/// Portable cross-device LWW sync snapshot for user settings (instructions and non-secret
/// connection metadata).
///
/// Merging two `SharedConfig` values is commutative, associative, and idempotent:
/// newer `updated_ms` wins per key, with a deterministic tie-breaker on equal timestamps.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SharedConfig {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub instructions: BTreeMap<String, SyncedPiece>,
    #[serde(default, skip_serializing_if = "is_default_synced_text")]
    pub own_words: SyncedText,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub forges: BTreeMap<String, SyncedForge>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub oauth_apps: BTreeMap<String, SyncedOAuthApp>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub connections: BTreeMap<String, SyncedConnection>,
}

fn lww_wins<T: Serialize + PartialEq>(current_ms: u64, current: &T, incoming_ms: u64, incoming: &T) -> bool {
    if current == incoming {
        return false;
    }
    match incoming_ms.cmp(&current_ms) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => {
            // Deterministic tie-breaker so convergence is commutative even on identical timestamps.
            let a = serde_json::to_string(current).unwrap_or_default();
            let b = serde_json::to_string(incoming).unwrap_or_default();
            b > a
        }
    }
}

fn is_active_instruction_piece(id: &str, piece: &SyncedPiece) -> bool {
    !id.trim().is_empty() && (piece.updated_ms > 0 || piece.yours.is_some() || piece.off || piece.deleted)
}

fn merge_lww_map<T: Clone + Serialize + PartialEq>(
    target: &mut BTreeMap<String, T>,
    incoming: &BTreeMap<String, T>,
    ts: impl Fn(&T) -> u64,
    active: impl Fn(&str, &T) -> bool,
) -> bool {
    let mut changed = false;
    for (id, value) in incoming {
        if id.trim().is_empty() {
            continue;
        }
        match target.get(id) {
            None if active(id, value) => {
                target.insert(id.clone(), value.clone());
                changed = true;
            }
            Some(current) if lww_wins(ts(current), current, ts(value), value) => {
                target.insert(id.clone(), value.clone());
                changed = true;
            }
            _ => {}
        }
    }
    changed
}

impl SharedConfig {
    fn prune_inert(&mut self) -> bool {
        let before = self.instructions.len() + self.forges.len() + self.oauth_apps.len() + self.connections.len();
        self.instructions.retain(|id, p| is_active_instruction_piece(id, p));
        self.forges.retain(|id, f| !id.trim().is_empty() && f.updated_ms > 0);
        self.oauth_apps.retain(|id, a| !id.trim().is_empty() && a.updated_ms > 0);
        self.connections.retain(|id, c| !id.trim().is_empty() && c.updated_ms > 0);
        self.instructions.len() + self.forges.len() + self.oauth_apps.len() + self.connections.len() != before
    }

    /// Merges `incoming` into `self` using per-entry LWW rules.
    /// Returns `true` if `self` changed.
    pub fn merge(&mut self, incoming: &SharedConfig) -> bool {
        let mut changed = self.prune_inert();
        changed |= merge_lww_map(
            &mut self.instructions,
            &incoming.instructions,
            |p| p.updated_ms,
            is_active_instruction_piece,
        );
        changed |= merge_lww_map(&mut self.forges, &incoming.forges, |f| f.updated_ms, |_, f| f.updated_ms > 0);
        changed |= merge_lww_map(&mut self.oauth_apps, &incoming.oauth_apps, |a| a.updated_ms, |_, a| a.updated_ms > 0);
        changed |=
            merge_lww_map(&mut self.connections, &incoming.connections, |c| c.updated_ms, |_, c| c.updated_ms > 0);
        if lww_wins(self.own_words.updated_ms, &self.own_words, incoming.own_words.updated_ms, &incoming.own_words) {
            self.own_words = incoming.own_words.clone();
            changed = true;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_config_lww_merge_is_commutative_idempotent_and_tolerates_legacy_roles_field() {
        let mut mac = SharedConfig::default();
        mac.instructions.insert(
            "tidying".into(),
            SyncedPiece {
                updated_ms: 2_500,
                yours: Some("Keep branches.".into()),
                from: "orig".into(),
                off: false,
                deleted: false,
            },
        );
        mac.own_words = SyncedText { updated_ms: 1_500, text: "Answer in French.".into() };

        let mut pc = SharedConfig::default();
        pc.instructions.insert(
            "pictures".into(),
            SyncedPiece { updated_ms: 5_000, yours: None, from: String::new(), off: true, deleted: false },
        );
        pc.own_words = SyncedText { updated_ms: 2_000, text: String::new() };

        let mut mac_then_pc = mac.clone();
        assert!(mac_then_pc.merge(&pc));
        assert!(!mac_then_pc.merge(&pc), "merge must be idempotent");

        let mut pc_then_mac = pc.clone();
        assert!(pc_then_mac.merge(&mac));
        assert!(!pc_then_mac.merge(&mac), "merge must be idempotent");

        assert_eq!(mac_then_pc, pc_then_mac, "merge must be commutative");
        assert_eq!(mac_then_pc.instructions["tidying"].yours.as_deref(), Some("Keep branches."));
        assert!(mac_then_pc.instructions["pictures"].off);
        assert_eq!(mac_then_pc.own_words.text, "");
        assert_eq!(mac_then_pc.own_words.updated_ms, 2_000);

        let legacy = r#"{"roles":{"reviewer":{"updated_ms":1000,"spec":{"label":"Reviewer"}}},"own_words":{"updated_ms":3000,"text":"Be concise."}}"#;
        let parsed: SharedConfig = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.own_words.text, "Be concise.");
        assert_eq!(parsed.own_words.updated_ms, 3_000);
        assert!(parsed.forges.is_empty());
        assert!(parsed.oauth_apps.is_empty());
        assert!(parsed.connections.is_empty());
    }

    #[test]
    fn shared_config_merges_forges_and_connections_with_tombstones() {
        let mut mac = SharedConfig::default();
        mac.forges.insert(
            "gitlab.com".into(),
            SyncedForge {
                updated_ms: 1_000,
                kind: ForgeKind::GitLab,
                account: "alice".into(),
                has_secret: true,
                secret_version: 1,
                deleted: false,
            },
        );
        let mut pc = SharedConfig::default();
        pc.forges.insert(
            "gitlab.com".into(),
            SyncedForge { updated_ms: 2_000, kind: ForgeKind::GitLab, deleted: true, ..Default::default() },
        );
        assert!(mac.merge(&pc));
        assert!(mac.forges["gitlab.com"].deleted);
        assert!(!mac.merge(&pc));
    }
}
