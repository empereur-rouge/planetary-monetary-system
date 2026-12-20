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

/// What a [`AuthorityRequest`] asks the approvers to approve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovedAct {
    /// A governance decision; the Coordinator announces it at submission
    /// (`announced_at_ms >= not_before_ms`).
    Proposal(ProposalDecision),
    /// Any other privileged payload, exactly as approved (authorization empty).
    Payload(crate::PlainPayload),
}

/// The subject of an approved `GovernanceProposal`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposalDecision {
    /// The change.
    pub update: pms_config::ConfigUpdate,
    /// Its tier.
    pub tier: pms_config::GovernanceTier,
    /// Public justification.
    pub reason: String,
}

/// A request for approvals — the document the approvers sign from
/// (`GET /admin/authority/requests/{id}`, or built offline for a recovery
/// rotation), into which each of them adds an approval
/// (`tools-cli authority-approve`), and which is then submitted as is
/// (`POST /admin/authority/submit`). Self-contained: the engine keeps no state
/// a restart could lose between the request and the submission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthorityRequest {
    /// 16 random bytes, hex.
    pub request_id: String,
    /// Network the act is valid on.
    pub network_id: String,
    /// Ledger the act is valid on.
    pub ledger_id: String,
    /// Payload kind (`"Seize"`, `"GovernanceProposal"`, …).
    pub kind: String,
    /// What is approved ([`crate::PlainPayload::approval_subject`]).
    pub subject: serde_json::Value,
    /// Earliest announcement of an approved proposal (ms).
    pub not_before_ms: u64,
    /// The sets whose quorum is needed, when the engine knows them
    /// (informative: the consensus reads them from the governed config).
    #[serde(default)]
    pub required: Vec<pms_config::AuthoritySet>,
    /// Approvals collected so far.
    #[serde(default)]
    pub approvals: Vec<AuthorityApproval>,
}

impl AuthorityRequest {
    /// A fresh request (new `request_id`, no approval) for a privileged
    /// `payload`; `None` if the payload cannot carry approvals.
    pub fn for_payload(
        payload: &crate::PlainPayload,
        network_id: &str,
        ledger_id: &str,
        not_before_ms: u64,
        required: Vec<pms_config::AuthoritySet>,
    ) -> Option<Self> {
        let (kind, subject) = payload.approval_subject()?;
        Some(Self {
            request_id: new_request_id(),
            network_id: network_id.to_string(),
            ledger_id: ledger_id.to_string(),
            kind: kind.to_string(),
            subject,
            not_before_ms,
            required,
            approvals: Vec::new(),
        })
    }

    /// The message every approver signs — recomputed from the subject, never
    /// taken from a server.
    pub fn message(&self) -> String {
        approval_message(
            &self.network_id,
            &self.ledger_id,
            &self.kind,
            &self.subject,
            &self.request_id,
            self.not_before_ms,
        )
    }

    /// Adds (or replaces) the approval of `approval.pubkey_hex`.
    pub fn add_approval(&mut self, approval: AuthorityApproval) {
        self.approvals
            .retain(|a| !a.pubkey_hex.eq_ignore_ascii_case(&approval.pubkey_hex));
        self.approvals.push(approval);
    }

    /// The authorization to embed in the payload.
    pub fn authorization(&self) -> AuthorityAuthorization {
        AuthorityAuthorization {
            request_id: self.request_id.clone(),
            not_before_ms: self.not_before_ms,
            approvals: self.approvals.clone(),
        }
    }

    /// The approved payload, approvals embedded — for any act but a
    /// governance proposal (announced by the Coordinator at submission).
    pub fn approved_payload(&self) -> Result<crate::PlainPayload, String> {
        match self.act()? {
            ApprovedAct::Payload(mut payload) => {
                if let Some(slot) = payload.authorization_slot() {
                    *slot = Some(self.authorization());
                }
                Ok(payload)
            }
            ApprovedAct::Proposal(_) => {
                Err("a governance proposal is announced by the Coordinator at submission".into())
            }
        }
    }

    /// The act the subject describes. Checked to round-trip: the payload
    /// rebuilt from the subject has exactly this subject again, so what the
    /// approvers read is what the consensus verifies.
    pub fn act(&self) -> Result<ApprovedAct, String> {
        if self.kind == "GovernanceProposal" {
            let d: ProposalDecision = serde_json::from_value(self.subject.clone())
                .map_err(|e| format!("subject is not a governance decision: {e}"))?;
            if serde_json::to_value(&d).ok().as_ref() != Some(&self.subject) {
                return Err("subject does not round-trip".into());
            }
            return Ok(ApprovedAct::Proposal(d));
        }
        let payload: crate::PlainPayload = serde_json::from_value(self.subject.clone())
            .map_err(|e| format!("subject is not a payload: {e}"))?;
        match payload.approval_subject() {
            Some((kind, subject)) if kind == self.kind && subject == self.subject => {
                Ok(ApprovedAct::Payload(payload))
            }
            Some((kind, _)) if kind != self.kind => Err(format!(
                "subject is a {kind}, the request says {}",
                self.kind
            )),
            Some(_) => Err("subject does not round-trip".into()),
            None => Err(format!("a {} cannot carry approvals", self.kind)),
        }
    }
}
