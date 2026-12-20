//! Cold authority at consensus (B4e, `docs/KEY_CUSTODY.md` §4–§6).
//!
//! Pure rules, called by `persist_block` before anything is applied:
//!
//! * [`required_sets`] — which approver sets must reach their quorum for a
//!   payload, given the ledger's governed config;
//! * [`verify`] — the payload's [`AuthorityAuthorization`] satisfies them:
//!   every approval comes from a required set, appears once and verifies over
//!   the canonical [`approval_message`]; each required set reaches its
//!   threshold; a governance proposal is not announced before `not_before_ms`.
//!
//! The `request_id` is consumed later, at the commit point (anti-replay).
//!
//! | Payload | Quorum required |
//! |---|---|
//! | `GovernanceProposal` | current set if the change **loosens**; plus every set the proposal installs (proof of possession) |
//! | `CoordinatorKeyRotate`, `LedgerOwnershipTransfer`, `Seize`, `Reverse`, `BridgeMint` | current set |
//! | `AcceptorUpdate` | current set if it **adds** acceptors |
//! | raw `ConfigUpdate` installing a set | refused: only through a proposal |
//! | anything else | none |

use crate::validations::signature::verify_detached_signature;
use pms_config::{AuthoritySet, ConfigUpdate, Direction, RuntimeConfig};
use pms_types::{AuthorityAuthorization, PlainPayload, approval_message};
use std::collections::BTreeSet;

/// Prefix of every refusal of this module (stable for clients and tests).
pub const COLD_AUTHORITY: &str = "cold authority";

/// Prefix of the refusal of a privileged payload that carries no approval
/// while some are required — the one the API turns into an approval request.
pub const APPROVAL_REQUIRED: &str = "cold authority: approval required";

/// Sets an update installs (`SetAuthority { Some(_) }`, batches included).
pub fn installed_sets(update: &ConfigUpdate) -> Vec<&AuthoritySet> {
    match update {
        ConfigUpdate::SetAuthority {
            authority: Some(set),
        } => vec![set],
        ConfigUpdate::BatchUpdate(updates) => updates.iter().flat_map(installed_sets).collect(),
        _ => Vec::new(),
    }
}

/// The refusal of a `request_id` already consumed (by `block`, when known).
pub fn already_used(request_id: &str, block: Option<&str>) -> String {
    match block {
        Some(block) => format!("{COLD_AUTHORITY}: approval already used (request {request_id}, block {block})"),
        None => format!("{COLD_AUTHORITY}: approval already used (request {request_id})"),
    }
}

/// The ledger's current set when `update` loosens `cfg` — the set whose
/// quorum a proposal of `update` carries ([`required_sets`]), that `persist`
/// records on the proposal (`GovernanceProposalRecord.approved_under`) and that
/// [`enact_authorized`] requires at enact.
pub fn approving_set<'a>(
    update: &ConfigUpdate,
    cfg: &'a RuntimeConfig,
) -> Option<&'a std::sync::Arc<AuthoritySet>> {
    cfg.authority
        .as_ref()
        .filter(|_| pms_config::direction(update, cfg) == Direction::Loosen)
}

/// The approver sets whose quorum `payload` needs under `cfg` (deduplicated).
pub fn required_sets(payload: &PlainPayload, cfg: &RuntimeConfig) -> Vec<AuthoritySet> {
    let current = || cfg.authority.as_deref().into_iter().collect::<Vec<_>>();
    let sets: Vec<&AuthoritySet> = match payload {
        PlainPayload::GovernanceProposal { update, .. } => {
            let mut v: Vec<&AuthoritySet> = approving_set(update, cfg).map(|a| a.as_ref()).into_iter().collect();
            v.extend(installed_sets(update));
            v
        }
        PlainPayload::AcceptorUpdate { add, .. } if !add.is_empty() => current(),
        PlainPayload::CoordinatorKeyRotate { .. }
        | PlainPayload::LedgerOwnershipTransfer { .. }
        | PlainPayload::Seize { .. }
        | PlainPayload::Reverse { .. }
        | PlainPayload::BridgeMint { .. } => current(),
        _ => Vec::new(),
    };
    let mut out: Vec<AuthoritySet> = Vec::with_capacity(sets.len());
    for s in sets {
        if !out.contains(s) {
            out.push(s.clone());
        }
    }
    out
}

/// Checks the cold-authority rules for `payload` on ledger `ledger_id` of
/// network `network_id`. `Ok(Some(request_id))`: approvals required and valid,
/// the id must be consumed at the commit point. `Ok(None)`: nothing required.
pub fn verify(
    payload: &PlainPayload,
    cfg: &RuntimeConfig,
    network_id: &str,
    ledger_id: &str,
) -> Result<Option<String>, String> {
    if let PlainPayload::ConfigUpdate(update) = payload {
        if !installed_sets(update).is_empty() {
            return Err(format!(
                "{COLD_AUTHORITY}: an authority set is installed only by a GovernanceProposal \
                 carrying the new set's approvals, never by a raw ConfigUpdate"
            ));
        }
        return Ok(None);
    }
    let required = required_sets(payload, cfg);
    let authorization = payload.authorization();
    let Some(auth) = authorization else {
        if required.is_empty() {
            return Ok(None);
        }
        let need: Vec<String> = required.iter().map(AuthoritySet::summary).collect();
        return Err(format!("{APPROVAL_REQUIRED} ({})", need.join(" + ")));
    };
    if required.is_empty() {
        return Err(format!(
            "{COLD_AUTHORITY}: approvals given but none is required for this payload"
        ));
    }
    check(payload, auth, &required, network_id, ledger_id)?;
    Ok(Some(auth.request_id.to_ascii_lowercase()))
}

fn check(
    payload: &PlainPayload,
    auth: &AuthorityAuthorization,
    required: &[AuthoritySet],
    network_id: &str,
    ledger_id: &str,
) -> Result<(), String> {
    let id = &auth.request_id;
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("{COLD_AUTHORITY}: request_id must be 16 bytes hex"));
    }
    if let PlainPayload::GovernanceProposal {
        announced_at_ms, ..
    } = payload
    {
        if *announced_at_ms < auth.not_before_ms {
            return Err(format!(
                "{COLD_AUTHORITY}: proposal announced at {announced_at_ms} before its approvals \
                 (not_before {}) — backdating refused",
                auth.not_before_ms
            ));
        }
    }
    let (kind, subject) = payload
        .approval_subject()
        .ok_or_else(|| format!("{COLD_AUTHORITY}: payload cannot carry approvals"))?;
    let message = approval_message(
        network_id,
        ledger_id,
        kind,
        &subject,
        id,
        auth.not_before_ms,
    );

    let mut signed = BTreeSet::new();
    for a in &auth.approvals {
        let pk = a.pubkey_hex.to_ascii_lowercase();
        if !required.iter().any(|s| s.contains(&pk)) {
            return Err(format!(
                "{COLD_AUTHORITY}: {}… is not an approver",
                short(&pk)
            ));
        }
        if !signed.insert(pk.clone()) {
            return Err(format!(
                "{COLD_AUTHORITY}: duplicate approval from {}…",
                short(&pk)
            ));
        }
        verify_detached_signature(message.as_bytes(), &pk, &a.signature_b64).map_err(|_| {
            format!(
                "{COLD_AUTHORITY}: invalid approval signature from {}…",
                short(&pk)
            )
        })?;
    }
    for set in required {
        // `AuthoritySet::validate` keeps the keys lower-case.
        let got = set
            .approvers
            .iter()
            .filter(|k| signed.contains(k.as_str()))
            .count();
        if got < set.threshold as usize {
            return Err(format!(
                "{COLD_AUTHORITY}: quorum not reached for the {} set ({got}/{})",
                set.summary(),
                set.threshold
            ));
        }
    }
    Ok(())
}

fn short(pk: &str) -> &str {
    &pk[..16.min(pk.len())]
}

/// May a pending proposal be enacted under `current`? A change that
/// **loosens** the current config, on a ledger that has an approver set, must
/// have been approved by **that** set when it was announced (`approved_under`,
/// recorded by `persist`). Otherwise a proposal announced before the set was
/// installed — or under another set — would loosen (or remove, or replace the
/// set) without the current approvers: it must be re-proposed with them.
pub fn enact_authorized(
    update: &ConfigUpdate,
    approved_under: Option<&AuthoritySet>,
    current: &RuntimeConfig,
) -> Result<(), String> {
    let Some(set) = approving_set(update, current) else {
        return Ok(());
    };
    if approved_under == Some(set.as_ref()) {
        return Ok(());
    }
    Err(format!(
        "{COLD_AUTHORITY}: this loosening was not approved by the ledger's current authority set \
         ({}) — cancel it, or propose it again with the set's approvals",
        set.summary()
    ))
}

/// Recovery rotation (§4.4): a `CoordinatorKeyRotate` signed by its **new**
/// key. Admitted by the single-writer gate and the rotation rules only with a
/// valid quorum of the current set and `grace_window_seconds == 0`.
pub fn is_recovery_rotation(payload: &PlainPayload, signer_pk: &str) -> bool {
    matches!(
        payload,
        PlainPayload::CoordinatorKeyRotate { new_pk, .. } if new_pk.trim().eq_ignore_ascii_case(signer_pk.trim())
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use pms_config::GovernanceTier;
    use pms_types::AuthorityApproval;
    use pms_wallet::{SignerBackend, Wallet};

    const NET: &str = "pms-test-v1";
    const LEDGER: &str = "main";

    fn approvers(n: usize) -> Vec<Wallet> {
        (0..n).map(|_| Wallet::generate()).collect()
    }
    fn set_of(w: &[Wallet], threshold: u8) -> AuthoritySet {
        AuthoritySet {
            threshold,
            approvers: w
                .iter()
                .map(|w| w.public_key_hex.to_ascii_lowercase())
                .collect(),
        }
    }
    fn cfg_with(set: Option<AuthoritySet>) -> RuntimeConfig {
        RuntimeConfig {
            authority: set.map(Into::into),
            ..Default::default()
        }
    }
    /// Sign `payload` (its subject) by `signers` and attach the authorization.
    fn approve(mut payload: PlainPayload, signers: &[&Wallet], not_before_ms: u64) -> PlainPayload {
        let request_id = pms_types::new_request_id();
        let (kind, subject) = payload.approval_subject().unwrap();
        let msg = approval_message(NET, LEDGER, kind, &subject, &request_id, not_before_ms);
        let approvals = signers
            .iter()
            .map(|w| AuthorityApproval {
                pubkey_hex: w.public_key_hex.clone(),
                signature_b64: w.sign(&msg).unwrap(),
            })
            .collect();
        *payload.authorization_slot().unwrap() = Some(AuthorityAuthorization {
            request_id,
            not_before_ms,
            approvals,
        });
        payload
    }
    fn seize() -> PlainPayload {
        PlainPayload::Seize {
            from_address: "8e1victim".into(),
            inputs: vec![],
            outputs: vec![],
            reason: "court order".into(),
            authorization: None,
        }
    }
    fn proposal(update: ConfigUpdate, announced_at_ms: u64) -> PlainPayload {
        PlainPayload::GovernanceProposal {
            proposal_id: "p".into(),
            update,
            tier: GovernanceTier::Constitution,
            reason: "test".into(),
            announced_at_ms,
            enact_after_ms: announced_at_ms,
            authorization: None,
        }
    }
    fn err(r: Result<Option<String>, String>) -> String {
        r.err().expect("expected a refusal")
    }

    #[test]
    fn without_a_set_nothing_is_required_and_stray_approvals_are_refused() {
        let cfg = cfg_with(None);
        assert_eq!(verify(&seize(), &cfg, NET, LEDGER), Ok(None));
        let w = approvers(1);
        let e = err(verify(&approve(seize(), &[&w[0]], 0), &cfg, NET, LEDGER));
        println!("no set, seize with approvals → {e}");
        assert!(e.contains("none is required"), "{e}");
    }

    #[test]
    fn a_seize_needs_the_quorum_of_the_current_set() {
        let w = approvers(3);
        let cfg = cfg_with(Some(set_of(&w, 2)));
        let none = err(verify(&seize(), &cfg, NET, LEDGER));
        let one = err(verify(&approve(seize(), &[&w[0]], 0), &cfg, NET, LEDGER));
        let two = verify(&approve(seize(), &[&w[0], &w[2]], 0), &cfg, NET, LEDGER).unwrap();
        println!("no approval → {none}");
        println!("1/2 → {one}");
        println!("2/2 → request {two:?}");
        assert!(none.contains("approval required (2-of-3)"), "{none}");
        assert!(
            one.contains("quorum not reached for the 2-of-3 set (1/2)"),
            "{one}"
        );
        assert_eq!(two.as_deref().map(str::len), Some(32));
    }

    #[test]
    fn foreign_duplicate_tampered_or_misplaced_approvals_are_refused() {
        let w = approvers(3);
        let cfg = cfg_with(Some(set_of(&w, 2)));
        let outsider = Wallet::generate();
        let foreign = err(verify(
            &approve(seize(), &[&w[0], &outsider], 0),
            &cfg,
            NET,
            LEDGER,
        ));
        let dup = err(verify(
            &approve(seize(), &[&w[0], &w[0]], 0),
            &cfg,
            NET,
            LEDGER,
        ));
        // Approvals for one seize reused on another (different reason).
        let mut other = approve(seize(), &[&w[0], &w[1]], 0);
        if let PlainPayload::Seize { reason, .. } = &mut other {
            *reason = "something else".into();
        }
        let tampered = err(verify(&other, &cfg, NET, LEDGER));
        // Same approvals checked on another network / ledger.
        let p = approve(seize(), &[&w[0], &w[1]], 0);
        let net = err(verify(&p, &cfg, "pms-mainnet-v1", LEDGER));
        let ledger = err(verify(&p, &cfg, NET, "eden"));
        println!(
            "outsider → {foreign}\nduplicate → {dup}\ntampered → {tampered}\nother network → {net}\nother ledger → {ledger}"
        );
        assert!(foreign.contains("is not an approver"), "{foreign}");
        assert!(dup.contains("duplicate approval"), "{dup}");
        for e in [&tampered, &net, &ledger] {
            assert!(e.contains("invalid approval signature"), "{e}");
        }
    }

    #[test]
    fn proposals_loosening_need_the_set_tightening_does_not() {
        let w = approvers(2);
        let cfg = cfg_with(Some(set_of(&w, 2)));
        let tighten = proposal(ConfigUpdate::SetMintEnabled { enabled: false }, 100);
        let loosen = proposal(ConfigUpdate::SetMintEnabled { enabled: true }, 100);
        assert_eq!(
            verify(&tighten, &cfg, NET, LEDGER),
            Ok(None),
            "tighten stays instant"
        );
        let e = err(verify(&loosen, &cfg, NET, LEDGER));
        println!("loosen without approvals → {e}");
        assert!(e.contains("approval required"), "{e}");
        assert!(
            verify(
                &approve(loosen.clone(), &[&w[0], &w[1]], 100),
                &cfg,
                NET,
                LEDGER
            )
            .unwrap()
            .is_some()
        );
        // Approved at t=200, announced at t=100: backdating refused.
        let back = err(verify(
            &approve(loosen, &[&w[0], &w[1]], 200),
            &cfg,
            NET,
            LEDGER,
        ));
        println!("backdated proposal → {back}");
        assert!(back.contains("backdating refused"), "{back}");
    }

    #[test]
    fn installing_a_set_needs_its_own_quorum_and_never_goes_raw() {
        let w = approvers(3);
        let new_set = set_of(&w, 2);
        let install = ConfigUpdate::SetAuthority {
            authority: Some(new_set.clone()),
        };
        let cfg = cfg_with(None);
        let no_pop = err(verify(&proposal(install.clone(), 10), &cfg, NET, LEDGER));
        let ok = verify(
            &approve(proposal(install.clone(), 10), &[&w[1], &w[2]], 10),
            &cfg,
            NET,
            LEDGER,
        );
        let raw = err(verify(
            &PlainPayload::ConfigUpdate(install.clone()),
            &cfg,
            NET,
            LEDGER,
        ));
        println!("install without proof of possession → {no_pop}");
        println!("install with 2/3 of the new set → {ok:?}");
        println!("raw ConfigUpdate install → {raw}");
        assert!(no_pop.contains("approval required (2-of-3)"), "{no_pop}");
        assert!(ok.unwrap().is_some());
        assert!(raw.contains("never by a raw ConfigUpdate"), "{raw}");

        // Replacing it: quorum of the current set AND of the new one.
        let v = approvers(2);
        let replace = proposal(
            ConfigUpdate::SetAuthority {
                authority: Some(set_of(&v, 2)),
            },
            10,
        );
        let cfg = cfg_with(Some(new_set));
        let only_new = err(verify(
            &approve(replace.clone(), &[&v[0], &v[1]], 10),
            &cfg,
            NET,
            LEDGER,
        ));
        let both = verify(
            &approve(replace, &[&w[0], &w[1], &v[0], &v[1]], 10),
            &cfg,
            NET,
            LEDGER,
        );
        println!("replace with the new set only → {only_new}");
        assert!(
            only_new.contains("quorum not reached for the 2-of-3 set"),
            "{only_new}"
        );
        assert!(both.unwrap().is_some());
    }

    #[test]
    fn removing_acceptors_stays_free_adding_needs_the_set() {
        let w = approvers(1);
        let cfg = cfg_with(Some(set_of(&w, 1)));
        let remove = PlainPayload::AcceptorUpdate {
            add: vec![],
            remove: vec!["8e1x".into()],
            authorization: None,
        };
        let add = PlainPayload::AcceptorUpdate {
            add: vec!["8e1x".into()],
            remove: vec![],
            authorization: None,
        };
        assert_eq!(verify(&remove, &cfg, NET, LEDGER), Ok(None));
        assert!(err(verify(&add, &cfg, NET, LEDGER)).contains("approval required"));
        assert!(
            verify(&approve(add, &[&w[0]], 0), &cfg, NET, LEDGER)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn recovery_rotation_is_the_one_signed_by_its_new_key() {
        let p = PlainPayload::CoordinatorKeyRotate {
            old_pk: "04aa".into(),
            new_pk: "04BB".into(),
            grace_window_seconds: 0,
            authorization: None,
        };
        assert!(is_recovery_rotation(&p, "04bb"));
        assert!(!is_recovery_rotation(&p, "04aa"));
        assert!(!is_recovery_rotation(&seize(), "04bb"));
    }
}
