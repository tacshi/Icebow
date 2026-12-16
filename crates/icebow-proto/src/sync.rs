//! Cross-device LWW sync snapshot (`SharedConfig`) for portable user instructions.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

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

/// Portable cross-device LWW sync snapshot for user settings (instructions).
///
/// Merging two `SharedConfig` values is commutative, associative, and idempotent:
/// newer `updated_ms` wins per key, with a deterministic tie-breaker on equal timestamps.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SharedConfig {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub instructions: BTreeMap<String, SyncedPiece>,
    #[serde(default, skip_serializing_if = "is_default_synced_text")]
    pub own_words: SyncedText,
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

impl SharedConfig {
    fn prune_inert(&mut self) -> bool {
        let before_inst_len = self.instructions.len();
        self.instructions.retain(|id, p| is_active_instruction_piece(id, p));
        self.instructions.len() != before_inst_len
    }

    fn merge_instructions(&mut self, incoming: &BTreeMap<String, SyncedPiece>) -> bool {
        let mut changed = false;
        for (id, incoming_piece) in incoming {
            if id.trim().is_empty() {
                continue;
            }
            match self.instructions.get(id) {
                None if is_active_instruction_piece(id, incoming_piece) => {
                    self.instructions.insert(id.clone(), incoming_piece.clone());
                    changed = true;
                }
                Some(current) if lww_wins(current.updated_ms, current, incoming_piece.updated_ms, incoming_piece) => {
                    self.instructions.insert(id.clone(), incoming_piece.clone());
                    changed = true;
                }
                _ => {}
            }
        }
        changed
    }

    /// Merges `incoming` into `self` using per-entry LWW rules.
    /// Returns `true` if `self` changed.
    pub fn merge(&mut self, incoming: &SharedConfig) -> bool {
        let mut changed = self.prune_inert();
        changed |= self.merge_instructions(&incoming.instructions);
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
    }
}
