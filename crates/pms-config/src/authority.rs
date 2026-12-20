//! Cold authority — the governed M-of-N approver set of a ledger (B4e,
//! `docs/KEY_CUSTODY.md` §4–§6).
//!
//! Once a ledger has an [`AuthoritySet`], the privileged human-triggered acts
//! (loosening proposals, key rotation, ledger transfer, seize, reverse, bridge
//! mint, adding acceptors) need `threshold` signatures of its approvers, checked
//! at consensus. The set itself is governed by `ConfigUpdate::SetAuthority`
//! (tier Constitution):
//!
//! * installing a first set **tightens** (it adds a requirement): instant;
//! * changing or removing a set **loosens**: full Constitution timelock, and a
//!   quorum of the current set.
//!
//! Every proposal that installs a set must also carry a quorum of the **new**
//! set (proof of possession), so a typo in a key cannot lock the ledger out of
//! every future loosening. That rule is enforced at consensus, next to the
//! signature checks.

use crate::governance_policy::Direction;
use serde::{Deserialize, Serialize};

/// Most approvers a set may have (each approval is verified at consensus).
pub const MAX_APPROVERS: usize = 16;

/// The approvers of a ledger and how many of them must agree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthoritySet {
    /// Signatures required (`1 ≤ threshold ≤ approvers.len()`).
    pub threshold: u8,
    /// Approver public keys, uncompressed SEC1 hex (`04…`, 130 chars),
    /// lower-case, distinct.
    pub approvers: Vec<String>,
}

impl AuthoritySet {
    /// Structural rules (the curve check of each key is the consensus'
    /// signature verification, and the proof of possession).
    pub fn validate(&self) -> Result<(), String> {
        let n = self.approvers.len();
        if n == 0 || n > MAX_APPROVERS {
            return Err(format!(
                "authority set: 1..={MAX_APPROVERS} approvers, got {n}"
            ));
        }
        if self.threshold == 0 || self.threshold as usize > n {
            return Err(format!(
                "authority set: threshold must be 1..={n}, got {}",
                self.threshold
            ));
        }
        let mut seen = std::collections::BTreeSet::new();
        for k in &self.approvers {
            let ok = k.len() == 130
                && k.starts_with("04")
                && k.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
            if !ok {
                return Err(format!(
                    "authority set: approver key must be lower-case uncompressed SEC1 hex (04…, 130 chars): {k}"
                ));
            }
            if !seen.insert(k.as_str()) {
                return Err(format!("authority set: duplicate approver {k}"));
            }
        }
        Ok(())
    }

    /// Is `pubkey_hex` one of the approvers (case-insensitive)?
    pub fn contains(&self, pubkey_hex: &str) -> bool {
        self.approvers
            .iter()
            .any(|k| k.eq_ignore_ascii_case(pubkey_hex))
    }

    /// Short human description.
    pub fn summary(&self) -> String {
        format!("{}-of-{}", self.threshold, self.approvers.len())
    }

    /// Direction of a change from `current` to `new`: adding a requirement
    /// where there was none tightens; any change or removal of an existing
    /// set loosens (conservative: a new set may be easier to satisfy).
    pub fn direction(current: Option<&AuthoritySet>, new: Option<&AuthoritySet>) -> Direction {
        match (current, new) {
            (None, _) => Direction::Tighten,
            (Some(c), Some(n)) if c == n => Direction::Tighten,
            _ => Direction::Loosen,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(b: u8) -> String {
        format!("04{}", hex_byte(b).repeat(64))
    }
    fn hex_byte(b: u8) -> String {
        format!("{b:02x}")
    }

    #[test]
    fn structural_rules() {
        let ok = AuthoritySet {
            threshold: 2,
            approvers: vec![key(1), key(2), key(3)],
        };
        assert!(ok.validate().is_ok());
        let cases = [
            (
                AuthoritySet {
                    threshold: 0,
                    approvers: vec![key(1)],
                },
                "threshold",
            ),
            (
                AuthoritySet {
                    threshold: 3,
                    approvers: vec![key(1), key(2)],
                },
                "threshold",
            ),
            (
                AuthoritySet {
                    threshold: 1,
                    approvers: vec![],
                },
                "approvers",
            ),
            (
                AuthoritySet {
                    threshold: 1,
                    approvers: vec![key(1), key(1)],
                },
                "duplicate",
            ),
            (
                AuthoritySet {
                    threshold: 1,
                    approvers: vec!["02ab".into()],
                },
                "uncompressed",
            ),
            (
                AuthoritySet {
                    threshold: 1,
                    approvers: vec![key(0xab).to_uppercase()],
                },
                "lower-case",
            ),
        ];
        for (set, why) in cases {
            let err = set.validate().err().unwrap_or_default();
            println!("{} → {err}", set.summary());
            assert!(err.contains(why), "{why}: {err}");
        }
    }

    #[test]
    fn installing_tightens_changing_or_removing_loosens() {
        let a = AuthoritySet {
            threshold: 2,
            approvers: vec![key(1), key(2), key(3)],
        };
        let b = AuthoritySet {
            threshold: 1,
            approvers: vec![key(1), key(2), key(3)],
        };
        assert_eq!(AuthoritySet::direction(None, Some(&a)), Direction::Tighten);
        assert_eq!(
            AuthoritySet::direction(Some(&a), Some(&a)),
            Direction::Tighten
        );
        assert_eq!(
            AuthoritySet::direction(Some(&a), Some(&b)),
            Direction::Loosen
        );
        assert_eq!(AuthoritySet::direction(Some(&a), None), Direction::Loosen);
        println!("install=Tighten, same=Tighten, change=Loosen, remove=Loosen");
    }
}
