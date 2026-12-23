//! Autorité par type de payload — qui a le droit de produire quel bloc.
//!
//! Extension de l'audit C-2 (v0.9.0) : les checks coordinator-only existaient
//! dans le `validate_block` legacy mais ce dernier a été retiré du hot path de
//! production. Résultat : `ConfigUpdate`, `Freeze`, `Seize`, `Reward`,
//! `TokenCreate`, `Bridge*`, `Contract*`… étaient appliqués par
//! `do_persist_block_internal` sans aucune vérification du signataire — seule
//! l'enforcement single-writer (couche bloc) les protégeait.
//!
//! Ce module centralise ces règles dans [`validate_payload_authority`],
//! appelée par les DEUX chemins (hot path `persist.rs` + legacy `check.rs`)
//! pour qu'elles ne puissent plus diverger.

use crate::validations::check::ValidatePolicy;
use pms_errors::ValidationError;
use pms_types::{PayloadEnvelope, PlainPayload};

/// Vérifie que `signer_pk` est le Coordinator attendu par la policy.
///
/// Si `policy.coordinator_public_key` est `None` (mode Dev pur, aucune clé
/// configurée ni hardcodée), l'enforcement est sauté avec un warn — en
/// Testnet/Mainnet la clé est toujours `Some` (constantes hardcodées dans
/// `pms-config`), donc ce chemin fail-open n'existe pas en production.
fn require_coordinator(
    signer_pk: Option<&str>,
    policy: &ValidatePolicy,
    action_name: &str,
) -> Result<(), ValidationError> {
    let Some(coord_pk) = &policy.coordinator_public_key else {
        tracing::warn!(
            "{action_name}: no coordinator_public_key configured (dev mode) — authority check skipped"
        );
        return Ok(());
    };
    match signer_pk {
        Some(spk) if spk.eq_ignore_ascii_case(coord_pk) => Ok(()),
        Some(spk) => Err(ValidationError::InvalidSignature(format!(
            "{action_name} signed by unauthorized key: {spk}. Expected Coordinator"
        ))),
        None => Err(ValidationError::InvalidSignature(format!(
            "{action_name} block must be signed by Coordinator"
        ))),
    }
}

/// Règles de consensus d'un engagement de passif (0.39.0 B5, DAG 3.37.0).
///
/// - forme : version, racines en hex, totaux canoniques > 0, actifs triés et
///   uniques ([`pms_liabilities::LiabilityCommitment::check_structure`]) ;
/// - réseau du bloc ;
/// - signé par le signataire du **bloc**, signature valide (high-S refusée) ;
/// - mêmes actifs et mêmes totaux que `total_supply`, actifs à supply nulle
///   exclus. Les deux viennent de la même passe sur le même instantané : un
///   écart prouve un arbre qui ne couvre pas toute la supply.
fn validate_liability_commitment(
    commitment: &pms_liabilities::LiabilityCommitment,
    total_supply: &[(Option<String>, String)],
    signer_pk: Option<&str>,
    policy: &ValidatePolicy,
) -> Result<(), ValidationError> {
    commitment
        .check_structure()
        .map_err(|_| ValidationError::Other("ReserveSnapshot: malformed liabilities commitment"))?;
    if commitment.network_id != policy.network_id {
        return Err(ValidationError::Other(
            "ReserveSnapshot: liabilities commitment is for another network",
        ));
    }
    match signer_pk {
        Some(spk) if spk.eq_ignore_ascii_case(&commitment.signer_pk) => {}
        _ => {
            return Err(ValidationError::InvalidSignature(
                "ReserveSnapshot: liabilities commitment not signed by the block signer".into(),
            ));
        }
    }
    commitment.verify_signature().map_err(|_| {
        ValidationError::InvalidSignature(
            "ReserveSnapshot: invalid liabilities commitment signature".into(),
        )
    })?;

    let mut supply: Vec<(Option<&str>, rust_decimal::Decimal)> = Vec::with_capacity(total_supply.len());
    for (asset, amount) in total_supply {
        let d = rust_decimal::Decimal::from_str_exact(amount).map_err(|_| {
            ValidationError::Other("ReserveSnapshot: total_supply amounts must be decimals")
        })?;
        if !d.is_zero() {
            supply.push((asset.as_deref(), d));
        }
    }
    supply.sort_by(|a, b| a.0.cmp(&b.0));
    let matches = supply.len() == commitment.assets.len()
        && supply.iter().zip(&commitment.assets).all(|((asset, total), ac)| {
            *asset == ac.asset_id.as_deref()
                && pms_liabilities::parse_amount(&ac.total).is_ok_and(|t| t == *total)
        });
    if !matches {
        return Err(ValidationError::Other(
            "ReserveSnapshot: liabilities totals differ from total_supply",
        ));
    }
    Ok(())
}

/// Valide l'AUTORITÉ et la structure minimale d'un payload sensible.
///
/// Couvre tous les types de payload réservés au Coordinator :
/// `Milestone`, `ConfigUpdate`, `Reward`, `EncryptedReward`, `TokenCreate`,
/// `BridgeLock`, `BridgeMint`, `Freeze`, `Unfreeze`, `Seize`, `Reverse`,
/// `ContractRegister`, `ContractUpdate`, `LedgerOwnershipTransfer`,
/// `CoordinatorKeyRotate`.
///
/// Les payloads à validation dédiée (`TxUtxo` → `validate_transaction_full`,
/// `Mint` → `validate_mint_security`, `Nft` → `validate_nft_action`,
/// `Genesis`) ne sont PAS traités ici. Les payloads chiffrés sont opaques —
/// validés à la structure seulement, en amont.
///
/// `policy.coordinator_public_key` doit refléter l'autorité COURANTE
/// (rotation incluse) côté hot path.
pub fn validate_payload_authority(
    signer_pk: Option<&str>,
    payload: Option<&PayloadEnvelope>,
    policy: &ValidatePolicy,
) -> Result<(), ValidationError> {
    let Some(PayloadEnvelope::Plain(pp)) = payload else {
        return Ok(()); // None ou Encrypted : rien à vérifier ici.
    };

    match pp {
        PlainPayload::Milestone { .. } => require_coordinator(signer_pk, policy, "Milestone"),
        PlainPayload::ConfigUpdate(_) => require_coordinator(signer_pk, policy, "ConfigUpdate"),
        // Registre des accepteurs (2.10 P3) — coordinator-only, comme
        // Freeze/Seize. C'est l'opérateur qui contracte avec ses accepteurs :
        // il n'existe pas de tiers dont la signature aurait un sens ici.
        // Contrairement à `SponsorAllowlistUpdate` (qui appartient au `creator`
        // d'un asset), ce registre décrit LE RÉSEAU, pas la politique d'un
        // émetteur — donc il relève de celui qui opère le réseau.
        PlainPayload::AcceptorUpdate { .. } => {
            require_coordinator(signer_pk, policy, "AcceptorUpdate")
        }
        // Gouvernance (plan §4) — coordinator-only ; le timelock + l'application
        // sont validés dans le hot path persist (pas ici, qui ne gère que l'autorité).
        PlainPayload::GovernanceProposal { .. } => {
            require_coordinator(signer_pk, policy, "GovernanceProposal")
        }
        PlainPayload::GovernanceEnact { .. } => {
            require_coordinator(signer_pk, policy, "GovernanceEnact")
        }
        PlainPayload::GovernanceCancel { .. } => {
            require_coordinator(signer_pk, policy, "GovernanceCancel")
        }
        PlainPayload::Reward { .. } => require_coordinator(signer_pk, policy, "Reward"),
        PlainPayload::EncryptedReward { .. } => {
            require_coordinator(signer_pk, policy, "EncryptedReward")
        }
        PlainPayload::TokenCreate(_) => require_coordinator(signer_pk, policy, "TokenCreate"),
        PlainPayload::SftClassCreate(_) => require_coordinator(signer_pk, policy, "SftClassCreate"),
        // SponsorSettle brûle depuis une adresse dont PERSONNE ne détient la
        // clé : aucun `unlocks` ne peut exister, donc la seule autorité possible
        // est la signature du bloc par le Coordinator — même modèle que
        // BridgeLock. Le montant brûlé est re-dérivé au consensus, pas déclaré.
        PlainPayload::SponsorSettle { inputs, .. } => {
            require_coordinator(signer_pk, policy, "SponsorSettle")?;
            if inputs.is_empty() {
                return Err(ValidationError::Other(
                    "SponsorSettle: at least one reserve input required",
                ));
            }
            Ok(())
        }
        PlainPayload::BridgeLock {
            inputs,
            dest_ledger_id,
            dest_address,
            ..
        } => {
            require_coordinator(signer_pk, policy, "BridgeLock")?;
            if inputs.is_empty() {
                return Err(ValidationError::Other(
                    "BridgeLock: at least one input required",
                ));
            }
            if dest_ledger_id.is_empty() || dest_address.is_empty() {
                return Err(ValidationError::Other(
                    "BridgeLock: dest_ledger_id and dest_address required",
                ));
            }
            Ok(())
        }
        PlainPayload::BridgeMint {
            outputs,
            lock_block_id,
            source_ledger_id,
            ..
        } => {
            require_coordinator(signer_pk, policy, "BridgeMint")?;
            if outputs.is_empty() {
                return Err(ValidationError::Other(
                    "BridgeMint: at least one output required",
                ));
            }
            if lock_block_id.is_empty() || source_ledger_id.is_empty() {
                return Err(ValidationError::Other(
                    "BridgeMint: lock_block_id and source_ledger_id required",
                ));
            }
            Ok(())
        }
        PlainPayload::Freeze { address, .. } => {
            require_coordinator(signer_pk, policy, "Freeze")?;
            if address.trim().is_empty() {
                return Err(ValidationError::Other("Freeze: address cannot be empty"));
            }
            Ok(())
        }
        PlainPayload::Unfreeze {
            address,
            freeze_block_id,
            ..
        } => {
            require_coordinator(signer_pk, policy, "Unfreeze")?;
            if address.trim().is_empty() || freeze_block_id.trim().is_empty() {
                return Err(ValidationError::Other(
                    "Unfreeze: address and freeze_block_id required",
                ));
            }
            Ok(())
        }
        PlainPayload::Seize {
            inputs,
            outputs,
            from_address,
            ..
        } => {
            require_coordinator(signer_pk, policy, "Seize")?;
            if inputs.is_empty() || outputs.is_empty() {
                return Err(ValidationError::Other("Seize: inputs and outputs required"));
            }
            if from_address.trim().is_empty() {
                return Err(ValidationError::Other(
                    "Seize: from_address cannot be empty",
                ));
            }
            Ok(())
        }
        PlainPayload::Reverse {
            original_block_id,
            inputs,
            outputs,
            ..
        } => {
            require_coordinator(signer_pk, policy, "Reverse")?;
            if original_block_id.trim().is_empty() || inputs.is_empty() || outputs.is_empty() {
                return Err(ValidationError::Other(
                    "Reverse: original_block_id, inputs and outputs required",
                ));
            }
            Ok(())
        }
        PlainPayload::ContractRegister(contract) => {
            require_coordinator(signer_pk, policy, "ContractRegister")?;
            if contract.contract_id.trim().is_empty() {
                return Err(ValidationError::Other(
                    "ContractRegister: contract_id cannot be empty",
                ));
            }
            if contract.name.trim().is_empty() {
                return Err(ValidationError::Other(
                    "ContractRegister: name cannot be empty",
                ));
            }
            if contract.actions.is_empty() {
                return Err(ValidationError::Other(
                    "ContractRegister: at least one action required",
                ));
            }
            // 0.35.0 A3 — un refund en PMS natif minterait du PMS hors de tout
            // budget d'émission : refusé au consensus.
            //
            // 0.36.0 B1c — `AccumulateRefund` est retirée : l'API la refuse pour
            // tout asset et le moteur ne l'évalue plus. Le consensus garde, lui,
            // le refus du natif SEUL : le DAG du testnet porte des
            // `ContractRegister` en asset custom (`edenite-cube-burn`) qu'un
            // nœud doit pouvoir rejouer depuis la genèse. Accepter un tel bloc
            // est sans effet (le bloc n'écrit pas le store de contrats et
            // l'action n'est jamais évaluée).
            if contract.actions.iter().any(|a| {
                matches!(
                    a,
                    pms_types_contract::ContractAction::AccumulateRefund { asset_id: None, .. }
                )
            }) {
                return Err(ValidationError::Other(
                    "ContractRegister: native PMS refunds are not allowed",
                ));
            }
            Ok(())
        }
        PlainPayload::ContractUpdate { contract_id, .. } => {
            require_coordinator(signer_pk, policy, "ContractUpdate")?;
            if contract_id.trim().is_empty() {
                return Err(ValidationError::Other(
                    "ContractUpdate: contract_id cannot be empty",
                ));
            }
            Ok(())
        }
        PlainPayload::LedgerOwnershipTransfer { ledger_id, .. } => {
            require_coordinator(signer_pk, policy, "LedgerOwnershipTransfer")?;
            if ledger_id.trim().is_empty() {
                return Err(ValidationError::Other(
                    "LedgerOwnershipTransfer: ledger_id cannot be empty",
                ));
            }
            Ok(())
        }
        PlainPayload::ReserveSnapshot {
            state_root,
            total_supply,
            liabilities,
            ..
        } => {
            require_coordinator(signer_pk, policy, "ReserveSnapshot")?;
            let root = state_root.trim();
            if root.len() != 64 || hex::decode(root).is_err() {
                return Err(ValidationError::Other(
                    "ReserveSnapshot: state_root must be 64 hex chars (SHA-256)",
                ));
            }
            for (_asset, amount) in total_supply {
                if rust_decimal::Decimal::from_str_exact(amount).is_err() {
                    return Err(ValidationError::Other(
                        "ReserveSnapshot: total_supply amounts must be decimals",
                    ));
                }
            }
            if let Some(commitment) = liabilities {
                validate_liability_commitment(commitment, total_supply, signer_pk, policy)?;
            }
            Ok(())
        }
        // Le jour du DAG (0.35.0 A6) : l'horloge des limites de transfert,
        // tenue par celui qui opère le réseau. Monotonie et borne d'horloge
        // vérifiées dans le hot path (elles dépendent de l'état du ledger).
        PlainPayload::ChainDay { .. } => require_coordinator(signer_pk, policy, "ChainDay"),
        // Lot de gains de jeu (0.36.0 B1) : le BLOC est forgé par le
        // Coordinator (single-writer) ; l'autorité du payload — la signature de
        // la clé de service enregistrée — est vérifiée dans le hot path, avec la
        // politique, le budget et les plafonds.
        PlainPayload::GameSettle { .. } => require_coordinator(signer_pk, policy, "GameSettle"),
        // Versement des récompenses (0.40.0 B3d) : coordinator-only — les
        // montants ne se choisissent pas, ils sont recalculés à la clôture ;
        // chaque ligne est confrontée au registre des dus dans le hot path.
        PlainPayload::HolderRewardPayout { .. } => {
            require_coordinator(signer_pk, policy, "HolderRewardPayout")
        }
        PlainPayload::CoordinatorKeyRotate { old_pk, new_pk, .. } => {
            // Le hot path applique en plus une règle plus stricte (signé par
            // la clé COURANTE + old_pk == courante) dans son handler dédié.
            require_coordinator(signer_pk, policy, "CoordinatorKeyRotate")?;
            if old_pk.trim().is_empty() || new_pk.trim().is_empty() {
                return Err(ValidationError::Other(
                    "CoordinatorKeyRotate: old_pk and new_pk must be non-empty",
                ));
            }
            if old_pk.trim() == new_pk.trim() {
                return Err(ValidationError::Other(
                    "CoordinatorKeyRotate: old_pk and new_pk must differ",
                ));
            }
            Ok(())
        }
        // Payloads à validation dédiée ailleurs (hot path + legacy).
        // TokenBurn est owner-signé (l'utilisateur brûle ses propres fonds) :
        // pas coordinator-only. Son autorisation (unlocks des inputs) +
        // conservation-burn sont vérifiées par `validate_token_burn_async` dans
        // le hot path, comme TxUtxo via `validate_transaction_full`.
        // MarketSettle est owner-signé (acheteur + vendeur déverrouillent leurs
        // propres inputs) : pas coordinator-only, comme TxUtxo/TokenBurn. Son
        // autorisation (unlocks des inputs) + conservation + le gate royalty sont
        // vérifiés dans le hot path (validate_plain_txutxo + validations::market).
        // RoyaltyUpdate est autorisé par la SIGNATURE du bénéficiaire courant
        // (co-signature, protocole 2.7), PAS par le coordinateur — d'où sa place
        // ici et non dans le groupe coordinator-only. La vérification de la
        // signature (contre le bénéficiaire courant résolu du registre) est faite
        // au persist (`do_persist_block_internal`), comme l'ownership d'un TxUtxo.
        // CustodialMint est autorisé par la SIGNATURE du `mint_authority` de l'asset
        // (protocole 2.8), PAS par le coordinateur — comme RoyaltyUpdate. La
        // vérification (signature + binding `unlock_matches_address` contre le
        // `mint_authority` résolu du registre + anti-replay + cap) est faite au
        // persist (`do_persist_block_internal`), comme l'ownership d'un TxUtxo.
        // SponsorPolicyUpdate est autorisé par la SIGNATURE du `creator` de
        // l'asset (protocole 2.9), PAS par le coordinateur — même modèle que
        // RoyaltyUpdate. La politique de sponsorisation engage l'argent du pool,
        // qui appartient à celui qui l'a approvisionné : le coordinateur ne doit
        // pas pouvoir l'ouvrir au spam ni couper le service d'un émetteur. La
        // vérification (signature + binding `unlock_matches_address` contre le
        // `creator` résolu du registre + version monotone) est faite au persist.
        PlainPayload::Genesis
        | PlainPayload::Mint { .. }
        | PlainPayload::TxUtxo(_)
        | PlainPayload::TokenBurn { .. }
        | PlainPayload::MarketSettle { .. }
        | PlainPayload::RoyaltyUpdate { .. }
        // AssetTransferPolicySet (2.10 P4) : même modèle que RoyaltyUpdate —
        // la politique appartient au `creator` de l'actif, pas au coordinateur.
        // La signature est vérifiée au persist, qui refuse en plus tout actif
        // déjà gravé.
        | PlainPayload::AssetTransferPolicySet { .. }
        | PlainPayload::SponsorPolicyUpdate { .. }
        // HolderRewardPolicySet (0.40.0 B3) : même modèle que
        // SponsorPolicyUpdate — la politique de récompense d'un actif appartient
        // à son `creator`, pas au coordinateur. Signature, couloir et
        // calendrier vérifiés au persist (`net_adapter::holder_rewards`).
        | PlainPayload::HolderRewardPolicySet { .. }
        // SponsorAllowlistUpdate : même modèle d'autorité que SponsorPolicyUpdate
        // — l'allowlist décide QUI dépense la réserve, donc elle appartient au
        // `creator`, pas au coordinateur. Signature vérifiée au persist.
        | PlainPayload::SponsorAllowlistUpdate { .. }
        // SponsorDeposit est owner-signé : les inputs de sa `tx` sont
        // déverrouillés par le déposant lui-même (validation complète dans le
        // hot path), donc personne ne peut déposer l'argent d'un tiers. Pas
        // coordinator-only — sinon seul l'admin pourrait approvisionner un pool,
        // exactement le défaut de l'ancien gas pool per-ledger.
        // SponsorWithdraw est autorisé par la SIGNATURE du `creator` : le
        // Coordinator forge le bloc mais ne peut PAS retirer l'argent d'un
        // émetteur sans elle. Vérifiée au persist, comme RoyaltyUpdate.
        | PlainPayload::SponsorWithdraw { .. }
        | PlainPayload::SponsorDeposit { .. }
        | PlainPayload::CustodialMint { .. }
        | PlainPayload::Nft(_) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pms_types::PlainPayload;

    fn policy_with_coord(pk: Option<&str>) -> ValidatePolicy {
        let mut p = ValidatePolicy::default();
        p.coordinator_public_key = pk.map(Into::into);
        p
    }

    fn freeze_payload() -> PayloadEnvelope {
        PayloadEnvelope::Plain(PlainPayload::Freeze {
            address: "8e1someaddr".into(),
            reason: "test".into(),
        })
    }

    #[test]
    fn coordinator_signed_freeze_accepted() {
        let policy = policy_with_coord(Some("04coordkey"));
        let r = validate_payload_authority(Some("04coordkey"), Some(&freeze_payload()), &policy);
        println!("coordinator freeze: {r:?}");
        assert!(r.is_ok());
    }

    #[test]
    fn foreign_signed_freeze_rejected() {
        let policy = policy_with_coord(Some("04coordkey"));
        let r = validate_payload_authority(Some("04attacker"), Some(&freeze_payload()), &policy);
        println!("attacker freeze: {r:?}");
        let err = format!("{:?}", r.expect_err("must reject"));
        assert!(err.contains("InvalidSignature"), "got: {err}");
    }

    #[test]
    fn unsigned_config_update_rejected() {
        let policy = policy_with_coord(Some("04coordkey"));
        let payload = PayloadEnvelope::Plain(PlainPayload::ConfigUpdate(
            pms_config::ConfigUpdate::SetFeeRate { bps: 100 },
        ));
        let r = validate_payload_authority(None, Some(&payload), &policy);
        println!("unsigned config update: {r:?}");
        assert!(r.is_err());
    }

    #[test]
    fn txutxo_not_gated_here() {
        // TxUtxo a sa propre validation (validate_transaction_full) — pas
        // d'autorité coordinator requise.
        let policy = policy_with_coord(Some("04coordkey"));
        let payload = PayloadEnvelope::Plain(PlainPayload::TxUtxo(pms_types::Transaction {
            inputs: vec![],
            outputs: vec![],
            fee: "0".into(),
            unlocks: vec![],
        }));
        let r = validate_payload_authority(Some("04anyone"), Some(&payload), &policy);
        println!("txutxo authority: {r:?}");
        assert!(r.is_ok());
    }
}
