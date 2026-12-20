//! Cold-authority approvals carried by privileged payloads (B4e,
//! `docs/KEY_CUSTODY.md` §5).
//!
//! A privileged payload (governance proposal, key rotation, ledger transfer,
//! seize, reverse, bridge mint, acceptor update) carries an optional
//! [`AuthorityAuthorization`]: the signatures of the ledger's approvers over
//! one canonical message ([`approval_message`]). The field is absent from the
//! JSON when `None`, so every historical block keeps its id.
//!
//! What the approvers sign is the **subject** of the act
//! ([`crate::PlainPayload::approval_subject`]): the payload without its
//! authorization, except for a governance proposal, where it is the decision
//! itself (`update`, `tier`, `reason`) — `announced_at_ms`, `enact_after_ms`
//! and `proposal_id` are fixed by the Coordinator when it announces, and the
//! consensus requires `announced_at_ms >= not_before_ms` so an approved
//! proposal cannot be backdated to shorten its timelock.

use serde::{Deserialize, Serialize};

/// Domain separator of every approval signature.
pub const APPROVAL_DOMAIN: &str = "pms/authority-approval/v1";

/// One approver's signature.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuthorityApproval {
    /// Approver public key, uncompressed SEC1 hex.
    pub pubkey_hex: String,
    /// ECDSA secp256k1 signature (base64 DER) of [`approval_message`].
    pub signature_b64: String,
}

/// The approvals of one privileged act.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuthorityAuthorization {
    /// 16 random bytes, hex — consumed once at consensus (anti-replay).
    pub request_id: String,
    /// For a governance proposal: `announced_at_ms` must be `>=` this.
    pub not_before_ms: u64,
    /// The signatures (distinct approvers).
    pub approvals: Vec<AuthorityApproval>,
}

/// The message every approver signs (UTF-8; signed and verified as
/// `SHA-256(message)` like every other signature of the system):
///
/// ```text
/// pms/authority-approval/v1\n<network_id>\n<ledger_id>\n<JSON {kind, subject, request_id, not_before_ms}>
/// ```
///
/// Domain, network and ledger make an approval unusable anywhere else.
pub fn approval_message(
    network_id: &str,
    ledger_id: &str,
    kind: &str,
    subject: &serde_json::Value,
    request_id: &str,
    not_before_ms: u64,
) -> String {
    let body = serde_json::json!({
        "kind": kind,
        "subject": subject,
        "request_id": request_id,
        "not_before_ms": not_before_ms,
    });
    format!("{APPROVAL_DOMAIN}\n{network_id}\n{ledger_id}\n{body}")
}

/// A fresh random request id (16 bytes, hex).
pub fn new_request_id() -> String {
    let mut b = [0u8; 16];
    rand::RngCore::fill_bytes(&mut rand::rng(), &mut b);
    hex::encode(b)
}
