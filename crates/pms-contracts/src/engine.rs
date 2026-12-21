//! Contract Engine — évaluation des contrats déclaratifs.
//!
//! Évalue les contrats enregistrés à la demande des handlers : frais de
//! transfert ([`evaluate_transfer`], à la préparation d'un transfert) et
//! conversion d'un burn de token en PMS natif ([`evaluate_token_burn`], voie B).
//! [`simulate_contract`] rejoue ces évaluations à blanc pour l'admin.
//!
//! Aucun contrat ne s'exécute plus sur un burn de NFT : l'action
//! `AccumulateRefund` a été retirée en 0.36.0 (les gains de jeu passent par le
//! payload `GameSettle`).

use pms_storage::{ContractStorage, InMemoryContractStore};
use pms_types_contract::{
    Contract, ContractAction, ContractTrigger, ON_NFT_BURN_RETIRED, TransferFeeFormula,
};
use pms_types_nft::NftMetadata;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::str::FromStr;

/// Crédit qu'un contrat produirait, tel que [`simulate_contract`] l'affiche
/// dans `burn_results` (aujourd'hui : le mint de PMS natif d'un `MintNative`).
///
/// Les noms de champs `refund_*` sont ceux du format JSON public de la
/// simulation ; ils datent de l'action retirée `AccumulateRefund`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContractResult {
    /// ID du contrat qui a été déclenché
    pub contract_id: String,
    /// Nom du contrat
    pub contract_name: String,
    /// Adresse du wallet crédité
    pub refund_address: String,
    /// Montant crédité
    pub refund_amount: Decimal,
    /// Asset crédité (None = PMS natif)
    pub asset_id: Option<String>,
    /// Détails de l'exécution (pour logging/audit)
    pub details: String,
}

/// Résultat de l'évaluation d'un contrat de frais de transfert.
///
/// Produit par [`evaluate_transfer()`] — chaque résultat correspond à un
/// `TxOutput` additionnel à insérer dans la transaction (déductif).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferFeeResult {
    /// ID du contrat qui a été déclenché
    pub contract_id: String,
    /// Nom du contrat
    pub contract_name: String,
    /// Adresse du bénéficiaire (créateur du ledger, treasury, etc.)
    pub beneficiary_address: String,
    /// Montant du frais prélevé (dans le même asset que le transfert)
    pub fee_amount: Decimal,
}

/// Évalue les contrats de frais de transfert pour un transfert donné.
///
/// Why a transfer's contract fees cannot be computed (0.38.0 B7d).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransferFeeError {
    /// The amount makes the fee arithmetic overflow `Decimal` — the caller's
    /// amount is out of range.
    Overflow(String),
    /// A contract's formula is invalid — a server-side misconfiguration.
    InvalidFormula(String),
}

impl std::fmt::Display for TransferFeeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TransferFeeError::Overflow(m) | TransferFeeError::InvalidFormula(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for TransferFeeError {}

impl TransferFeeError {
    fn in_contract(self, name: &str) -> Self {
        let wrap = |m: String| format!("transfer fee of contract '{name}' cannot be computed: {m}");
        match self {
            TransferFeeError::Overflow(m) => TransferFeeError::Overflow(wrap(m)),
            TransferFeeError::InvalidFormula(m) => TransferFeeError::InvalidFormula(wrap(m)),
        }
    }
}

/// Cherche les contrats avec trigger `OnTransfer` dont le scope inclut `ledger_id`.
/// Retourne les frais à ajouter comme `TxOutput` additionnels dans la transaction.
///
/// # Arguments
/// * `contract_store` - Store contenant les contrats enregistrés
/// * `ledger_id` - ID du ledger où le transfert a lieu
/// * `asset_id` - Asset transféré (`None` = PMS, `Some("edenite")` = EDN)
/// * `transfer_amount` - Montant du transfert (pour le calcul du pourcentage)
///
/// # Errors
///
/// A fee that cannot be computed — the arithmetic overflows `Decimal` on an
/// absurd amount (0.38.0 B7d), or a formula is invalid — refuses the
/// transfer instead of panicking or silently dropping the contract's fee.
pub fn evaluate_transfer(
    contract_store: &dyn ContractStorage,
    ledger_id: &str,
    asset_id: Option<&str>,
    transfer_amount: Decimal,
) -> Result<Vec<TransferFeeResult>, TransferFeeError> {
    let contracts = match contract_store.find_transfer_contracts(asset_id, ledger_id) {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("ContractEngine: failed to find transfer contracts: {e}");
            return Ok(vec![]);
        }
    };

    if contracts.is_empty() {
        tracing::debug!(
            "ContractEngine: no transfer contracts for asset={:?} on ledger={}",
            asset_id,
            ledger_id,
        );
        return Ok(vec![]);
    }

    tracing::debug!(
        "ContractEngine: evaluating {} transfer contract(s) for {} {} on ledger={}",
        contracts.len(),
        transfer_amount,
        asset_id.unwrap_or("PMS"),
        ledger_id,
    );

    let mut results = Vec::new();

    for contract in &contracts {
        for action in &contract.actions {
            match action {
                ContractAction::TransferFee { formula, splits } => {
                    let total_fee = evaluate_transfer_formula(formula, transfer_amount)
                        .map_err(|e| e.in_contract(&contract.name))?;
                    if total_fee > Decimal::ZERO && !splits.is_empty() {
                        // Répartit le frais total entre les splits.
                        // Le dernier split récupère le reste pour éviter la poussière
                        // due aux arrondis (dust-free rounding).
                        let mut distributed = Decimal::ZERO;
                        let last_idx = splits.len() - 1;
                        let split_overflow =
                            || TransferFeeError::Overflow("transfer fee split overflows".into());

                        for (i, split) in splits.iter().enumerate() {
                            let split_amount = if i < last_idx {
                                let a = total_fee
                                    .checked_mul(Decimal::from(split.share_bps))
                                    .map(|v| v / Decimal::from(10_000u32))
                                    .ok_or_else(split_overflow)?
                                    .round_dp(8);
                                distributed = distributed
                                    .checked_add(a)
                                    .ok_or_else(split_overflow)?;
                                a
                            } else {
                                // Dernier split : total_fee - sum(précédents)
                                total_fee
                                    .checked_sub(distributed)
                                    .ok_or_else(split_overflow)?
                                    .round_dp(8)
                            };

                            if split_amount > Decimal::ZERO {
                                tracing::info!(
                                    "ContractEngine: transfer fee '{}' v{}: {} {} → {} to {} ({}bps)",
                                    contract.name,
                                    contract.version,
                                    transfer_amount,
                                    asset_id.unwrap_or("PMS"),
                                    split_amount,
                                    &split.address[..20.min(split.address.len())],
                                    split.share_bps,
                                );
                                results.push(TransferFeeResult {
                                    contract_id: contract.contract_id.clone(),
                                    contract_name: contract.name.clone(),
                                    beneficiary_address: split.address.clone(),
                                    fee_amount: split_amount,
                                });
                            }
                        }
                    }
                }
                // Seul TransferFee s'applique à un transfert.
                _ => {}
            }
        }
    }

    Ok(results)
}

/// Évalue une formule de frais de transfert sur un montant décimal
/// (arithmétique vérifiée : un dépassement est une erreur, pas une panique).
fn evaluate_transfer_formula(
    formula: &TransferFeeFormula,
    amount: Decimal,
) -> Result<Decimal, TransferFeeError> {
    use TransferFeeError::{InvalidFormula, Overflow};
    match formula {
        TransferFeeFormula::PercentageBps { rate_bps } => {
            if *rate_bps > 10_000 {
                return Err(InvalidFormula(format!(
                    "PercentageBps: rate_bps {rate_bps} exceeds 100%"
                )));
            }
            let fee = amount
                .checked_mul(Decimal::from(*rate_bps))
                .ok_or_else(|| Overflow(format!("PercentageBps: amount {amount} too large")))?
                / Decimal::from(10_000u32);
            Ok(fee.round_dp(8))
        }
        TransferFeeFormula::FixedAmount { amount: fixed } => {
            let fee = Decimal::from_str(fixed)
                .map_err(|e| InvalidFormula(format!("FixedAmount: invalid amount '{fixed}': {e}")))?;
            if fee < Decimal::ZERO {
                return Err(InvalidFormula(format!("FixedAmount: negative fee '{fixed}'")));
            }
            Ok(fee.round_dp(8))
        }
    }
}

/// Résultat de l'évaluation d'un `OnTokenBurn` → mint de PMS natif (voie B).
///
/// Produit par [`evaluate_token_burn`]. Le mint réel n'est PAS fait ici : le
/// serveur exécute le mint **sous le budget d'émission partagé** (`EmissionGate`)
/// — le contrat ne porte que la politique (le taux R).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MintNativeResult {
    /// ID du contrat déclenché.
    pub contract_id: String,
    /// Nom du contrat.
    pub contract_name: String,
    /// Bénéficiaire du mint (le burner).
    pub recipient: String,
    /// Montant de PMS natif à minter (= `burn × R`).
    pub amount: Decimal,
    /// Détails (audit / logging).
    pub details: String,
}

/// Évalue les contrats `OnTokenBurn{asset_id}` déclenchés par un burn de token
/// (voie B, plan §3.1).
///
/// Retourne des instructions de **mint de PMS natif** (action [`ContractAction::MintNative`]
/// → `burn_amount × rate_numerator / rate_denominator`). Le mint réel est exécuté
/// par l'appelant SOUS le budget d'émission partagé (`EmissionGate`) — le moteur
/// de contrats ne connaît jamais le mint natif, seulement le taux. `EmitEvent`
/// est loggé ; `TransferFee` et l'action retirée `AccumulateRefund` sont
/// ignorées.
pub fn evaluate_token_burn(
    contract_store: &dyn ContractStorage,
    ledger_id: &str,
    burner_address: &str,
    asset_id: &str,
    burn_amount: Decimal,
) -> Vec<MintNativeResult> {
    let contracts = match contract_store.find_token_burn_contracts(asset_id, ledger_id) {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("ContractEngine: failed to find token-burn contracts: {e}");
            return vec![];
        }
    };
    if contracts.is_empty() {
        return vec![];
    }

    let mut results = Vec::new();
    for contract in &contracts {
        for action in &contract.actions {
            match action {
                ContractAction::MintNative {
                    rate_numerator,
                    rate_denominator,
                } => {
                    if *rate_denominator == 0 {
                        tracing::error!(
                            "ContractEngine: MintNative rate_denominator is zero in contract '{}'",
                            contract.name
                        );
                        continue;
                    }
                    // Arithmétique vérifiée (0.38.0 B7d) : un dépassement ne mint rien.
                    let Some(scaled) = burn_amount.checked_mul(Decimal::from(*rate_numerator))
                    else {
                        tracing::error!(
                            "ContractEngine: MintNative of contract '{}' overflows on burn {burn_amount} — no mint",
                            contract.name
                        );
                        continue;
                    };
                    let amount = (scaled / Decimal::from(*rate_denominator)).round_dp(8);
                    if amount > Decimal::ZERO {
                        let details = format!(
                            "Contract '{}' v{}: {} {} burned → {} PMS mint (R={}/{})",
                            contract.name,
                            contract.version,
                            burn_amount,
                            asset_id,
                            amount,
                            rate_numerator,
                            rate_denominator,
                        );
                        tracing::info!("ContractEngine: {details}");
                        results.push(MintNativeResult {
                            contract_id: contract.contract_id.clone(),
                            contract_name: contract.name.clone(),
                            recipient: burner_address.to_string(),
                            amount,
                            details,
                        });
                    }
                }
                ContractAction::EmitEvent { event_type } => {
                    tracing::info!(
                        "ContractEngine: event '{}' from token-burn contract '{}'",
                        event_type,
                        contract.name
                    );
                }
                // Non applicables sur un burn de token.
                ContractAction::AccumulateRefund { .. } | ContractAction::TransferFee { .. } => {}
            }
        }
    }
    results
}

// ═══════════════════════════════════════════════════════════════════════════
// Simulation / Dry-run
// ═══════════════════════════════════════════════════════════════════════════

/// Événement fictif fourni par l'admin pour simuler l'évaluation d'un contrat.
///
/// Permet de tester le comportement d'un contrat candidat contre un événement
/// réaliste sans persister quoi que ce soit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SimulationEvent {
    /// Simule un burn de NFT. Accepté pour compatibilité du format : aucun
    /// contrat ne s'exécute plus sur un burn de NFT, la simulation répond
    /// `matched: false` avec la raison `ON_NFT_BURN_RETIRED`.
    NftBurn {
        /// Ledger où le burn a lieu.
        ledger_id: String,
        /// Adresse du wallet qui burn.
        burner_address: String,
        /// Type de NFT (optionnel — `None` = wildcard).
        nft_type: Option<String>,
        /// Metadata du NFT.
        metadata: Option<NftMetadata>,
        /// Nombre de NFTs burnés.
        token_count: u64,
    },
    /// Simule un transfert de tokens.
    Transfer {
        /// Ledger où le transfert a lieu.
        ledger_id: String,
        /// Asset transféré (`None` = PMS natif).
        asset_id: Option<String>,
        /// Montant du transfert (chaîne décimale pour précision JSON).
        transfer_amount: String,
    },
    /// Simule un burn de token fungible (voie B, `MintNative`).
    TokenBurn {
        /// Ledger où le burn a lieu.
        ledger_id: String,
        /// Asset brûlé.
        asset_id: String,
        /// Montant brûlé (chaîne décimale).
        burn_amount: String,
    },
}

impl SimulationEvent {
    /// Retourne le `ledger_id` de l'événement.
    pub fn ledger_id(&self) -> &str {
        match self {
            SimulationEvent::NftBurn { ledger_id, .. } => ledger_id,
            SimulationEvent::Transfer { ledger_id, .. } => ledger_id,
            SimulationEvent::TokenBurn { ledger_id, .. } => ledger_id,
        }
    }
}

/// Résultat complet d'une simulation de contrat (dry-run).
///
/// Contient les résultats d'évaluation, les raisons de non-match,
/// et la liste des contrats existants qui seraient aussi déclenchés.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimulationResult {
    /// Le contrat candidat a-t-il matché l'événement (trigger + scope) ?
    pub matched: bool,
    /// Raison du non-match (rempli si `matched == false`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub match_reason: Option<String>,
    /// Crédits produits (mint `MintNative` d'un burn de token).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub burn_results: Vec<ContractResult>,
    /// Résultats des actions `TransferFee`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub transfer_fee_results: Vec<TransferFeeResult>,
    /// Avertissements.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// Contrats existants qui matcheraient le même événement
    /// (utile pour détecter les conflits/interactions).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub existing_contract_matches: Vec<ExistingContractMatch>,
}

/// Résumé d'un contrat existant qui matche le même événement simulé.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExistingContractMatch {
    /// ID du contrat existant.
    pub contract_id: String,
    /// Nom du contrat existant.
    pub contract_name: String,
    /// Version actuelle du contrat existant.
    pub version: u32,
}

/// Simule l'évaluation d'un contrat candidat contre un événement fictif.
///
/// Le contrat n'est **PAS** persisté. Un `InMemoryContractStore` éphémère est
/// créé avec le contrat candidat + les contrats existants du store réel, puis
/// l'évaluation est lancée.
///
/// # Arguments
/// * `existing_store` — Store réel contenant les contrats déjà enregistrés.
/// * `candidate` — Le contrat à simuler (pas encore enregistré).
/// * `event` — L'événement fictif à évaluer.
///
/// # Returns
/// Un [`SimulationResult`] avec les résultats détaillés, ou une erreur si
/// les paramètres de l'événement sont invalides.
pub fn simulate_contract(
    existing_store: &dyn ContractStorage,
    candidate: &Contract,
    event: &SimulationEvent,
) -> anyhow::Result<SimulationResult> {
    let event_ledger = event.ledger_id();

    // ── 1. Vérifier scope match ────────────────────────────────────────
    if !candidate.scope.matches(event_ledger) {
        return Ok(SimulationResult {
            matched: false,
            match_reason: Some(format!(
                "Contract scope {:?} does not match event ledger \"{}\"",
                candidate.scope, event_ledger,
            )),
            burn_results: vec![],
            transfer_fee_results: vec![],
            warnings: vec![],
            existing_contract_matches: vec![],
        });
    }

    // ── 2. Vérifier trigger match ──────────────────────────────────────
    let trigger_mismatch = match (&candidate.trigger, event) {
        // 0.36.0 B1c — plus rien ne s'exécute sur un burn de NFT.
        (_, SimulationEvent::NftBurn { .. }) => Some(ON_NFT_BURN_RETIRED.to_string()),
        (ContractTrigger::OnTransfer { .. }, SimulationEvent::Transfer { .. }) => None,
        (ContractTrigger::OnTokenBurn { .. }, SimulationEvent::TokenBurn { .. }) => None,
        (trigger, _) => Some(format!(
            "Contract trigger {:?} does not match event type {}",
            trigger,
            match event {
                SimulationEvent::NftBurn { .. } => "NftBurn",
                SimulationEvent::Transfer { .. } => "Transfer",
                SimulationEvent::TokenBurn { .. } => "TokenBurn",
            },
        )),
    };

    if let Some(reason) = trigger_mismatch {
        return Ok(SimulationResult {
            matched: false,
            match_reason: Some(reason),
            burn_results: vec![],
            transfer_fee_results: vec![],
            warnings: vec![],
            existing_contract_matches: vec![],
        });
    }

    // ── 3. Construire le store éphémère ────────────────────────────────
    let ephemeral = InMemoryContractStore::new();

    // Copier les contrats existants
    let existing_contracts = existing_store.list_contracts()?;
    for c in &existing_contracts {
        ephemeral.put_contract(c)?;
    }

    // Insérer le candidat (force enabled = true pour la simulation)
    let mut candidate_enabled = candidate.clone();
    candidate_enabled.enabled = true;
    ephemeral.put_contract(&candidate_enabled)?;

    // ── 4. Évaluer selon le type d'événement ───────────────────────────
    let mut burn_results = Vec::new();
    let mut transfer_fee_results = Vec::new();
    let warnings = Vec::new();

    match event {
        // Refusé à l'étape 2.
        SimulationEvent::NftBurn { .. } => {}

        SimulationEvent::Transfer {
            ledger_id,
            asset_id,
            transfer_amount,
        } => {
            let amount = Decimal::from_str(transfer_amount).map_err(|e| {
                anyhow::anyhow!("Invalid transfer_amount '{}': {}", transfer_amount, e)
            })?;

            let all_results = evaluate_transfer(&ephemeral, ledger_id, asset_id.as_deref(), amount)?;
            transfer_fee_results = all_results
                .into_iter()
                .filter(|r| r.contract_id == candidate.contract_id)
                .collect();
        }

        SimulationEvent::TokenBurn {
            ledger_id,
            asset_id,
            burn_amount,
        } => {
            let amount = Decimal::from_str(burn_amount)
                .map_err(|e| anyhow::anyhow!("Invalid burn_amount '{}': {}", burn_amount, e))?;
            // burner_address est sans importance en dry-run (on montre juste le
            // montant de PMS qui serait minté).
            let all_results =
                evaluate_token_burn(&ephemeral, ledger_id, "simulation", asset_id, amount);
            // MintNativeResult → ContractResult pour l'affichage (asset None =
            // PMS natif minté au burner).
            burn_results = all_results
                .into_iter()
                .filter(|r| r.contract_id == candidate.contract_id)
                .map(|r| ContractResult {
                    contract_id: r.contract_id,
                    contract_name: r.contract_name,
                    refund_address: r.recipient,
                    refund_amount: r.amount,
                    asset_id: None,
                    details: r.details,
                })
                .collect();
        }
    }

    // ── 5. Trouver les contrats existants qui matcheraient aussi ────────
    let existing_contract_matches = match event {
        SimulationEvent::NftBurn { .. } => vec![], // refusé à l'étape 2
        SimulationEvent::Transfer {
            ledger_id,
            asset_id,
            transfer_amount,
        } => {
            // Parsing already validated above
            if let Ok(amount) = Decimal::from_str(transfer_amount) {
                let orig_results =
                    evaluate_transfer(existing_store, ledger_id, asset_id.as_deref(), amount)
                        .unwrap_or_default();
                dedup_existing_matches(
                    &orig_results
                        .iter()
                        .map(|r| (&r.contract_id, &r.contract_name))
                        .collect::<Vec<_>>(),
                    &existing_contracts,
                )
            } else {
                vec![]
            }
        }
        SimulationEvent::TokenBurn {
            ledger_id,
            asset_id,
            burn_amount,
        } => {
            if let Ok(amount) = Decimal::from_str(burn_amount) {
                let orig_results =
                    evaluate_token_burn(existing_store, ledger_id, "simulation", asset_id, amount);
                dedup_existing_matches(
                    &orig_results
                        .iter()
                        .map(|r| (&r.contract_id, &r.contract_name))
                        .collect::<Vec<_>>(),
                    &existing_contracts,
                )
            } else {
                vec![]
            }
        }
    };

    Ok(SimulationResult {
        matched: true,
        match_reason: None,
        burn_results,
        transfer_fee_results,
        warnings,
        existing_contract_matches,
    })
}

/// Dé-duplique les contrats existants matchés et retourne un résumé.
fn dedup_existing_matches(
    result_ids: &[(&String, &String)],
    existing_contracts: &[Contract],
) -> Vec<ExistingContractMatch> {
    let mut seen = std::collections::HashSet::new();
    let mut matches = Vec::new();

    for (contract_id, _) in result_ids {
        if seen.insert(contract_id.as_str()) {
            if let Some(c) = existing_contracts
                .iter()
                .find(|c| &c.contract_id == *contract_id)
            {
                matches.push(ExistingContractMatch {
                    contract_id: c.contract_id.clone(),
                    contract_name: c.name.clone(),
                    version: c.version,
                });
            }
        }
    }

    matches
}

#[cfg(test)]
mod tests {
    use super::*;
    use pms_storage::InMemoryContractStore;
    use pms_types_contract::*;

    // ─── Transfer fee tests ─────────────────────────────────────────────

    fn make_transfer_fee_contract(scope: ContractScope, formula: TransferFeeFormula) -> Contract {
        Contract {
            contract_id: "eden-transfer-fee".into(),
            name: "eden-transfer-fee".into(),
            scope,
            trigger: ContractTrigger::OnTransfer { asset_id: None },
            actions: vec![ContractAction::TransferFee {
                formula,
                splits: vec![TransferFeeSplit {
                    address: "pms1creator".into(),
                    share_bps: 10_000,
                }],
            }],
            enabled: true,
            version: 1,
        }
    }

    #[test]
    fn test_transfer_fee_percentage() {
        let store = InMemoryContractStore::new();
        store
            .put_contract(&make_transfer_fee_contract(
                ContractScope::Ledger(vec!["eden".into()]),
                TransferFeeFormula::PercentageBps { rate_bps: 500 }, // 5%
            ))
            .unwrap();

        let results = evaluate_transfer(&store, "eden", Some("edenite"), Decimal::from(100)).unwrap();

        println!("Transfer fee results: {results:?}");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].fee_amount, Decimal::from(5)); // 5% of 100
        assert_eq!(results[0].beneficiary_address, "pms1creator");
        println!(
            "5% transfer fee on 100 EDN → {} fee: OK",
            results[0].fee_amount
        );
    }

    #[test]
    fn test_transfer_fee_fixed_amount() {
        let store = InMemoryContractStore::new();
        store
            .put_contract(&make_transfer_fee_contract(
                ContractScope::Global,
                TransferFeeFormula::FixedAmount {
                    amount: "2.5".into(),
                },
            ))
            .unwrap();

        let results = evaluate_transfer(&store, "eden", Some("edenite"), Decimal::from(100)).unwrap();

        println!("Fixed transfer fee results: {results:?}");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].fee_amount, Decimal::from_str("2.5").unwrap());
        println!("Fixed 2.5 transfer fee → {}: OK", results[0].fee_amount);
    }

    #[test]
    fn test_transfer_fee_no_matching_contract() {
        let store = InMemoryContractStore::new();
        // Contract on eden, but we transfer on main
        store
            .put_contract(&make_transfer_fee_contract(
                ContractScope::Ledger(vec!["eden".into()]),
                TransferFeeFormula::PercentageBps { rate_bps: 500 },
            ))
            .unwrap();

        let results = evaluate_transfer(&store, "main", None, Decimal::from(100)).unwrap();

        println!("No matching contract results: {results:?}");
        assert!(results.is_empty());
        println!("No transfer fee on wrong ledger: OK");
    }

    #[test]
    fn test_transfer_fee_scope_filter() {
        let store = InMemoryContractStore::new();
        store
            .put_contract(&make_transfer_fee_contract(
                ContractScope::Ledger(vec!["eden".into()]),
                TransferFeeFormula::PercentageBps { rate_bps: 300 }, // 3%
            ))
            .unwrap();

        // Should fire on eden
        let r1 = evaluate_transfer(&store, "eden", Some("edenite"), Decimal::from(200)).unwrap();
        assert_eq!(r1.len(), 1);
        assert_eq!(r1[0].fee_amount, Decimal::from(6)); // 3% of 200
        println!("Transfer fee fires on eden: {} fee: OK", r1[0].fee_amount);

        // Should NOT fire on main
        let r2 = evaluate_transfer(&store, "main", None, Decimal::from(200)).unwrap();
        assert!(r2.is_empty());
        println!("Transfer fee silent on main: OK");
    }

    #[test]
    fn test_transfer_fee_asset_filter() {
        let store = InMemoryContractStore::new();
        // Contract only for "edenite" transfers
        let contract = Contract {
            contract_id: "edn-only-fee".into(),
            name: "edn-only-fee".into(),
            scope: ContractScope::Ledger(vec!["eden".into()]),
            trigger: ContractTrigger::OnTransfer {
                asset_id: Some("edenite".into()),
            },
            actions: vec![ContractAction::TransferFee {
                formula: TransferFeeFormula::PercentageBps { rate_bps: 500 },
                splits: vec![TransferFeeSplit {
                    address: "pms1creator".into(),
                    share_bps: 10_000,
                }],
            }],
            enabled: true,
            version: 1,
        };
        store.put_contract(&contract).unwrap();

        // EDN transfer → should match
        let r1 = evaluate_transfer(&store, "eden", Some("edenite"), Decimal::from(100)).unwrap();
        assert_eq!(r1.len(), 1);
        println!("Asset-specific contract matches EDN: OK");

        // PMS transfer → should NOT match
        let r2 = evaluate_transfer(&store, "eden", None, Decimal::from(100)).unwrap();
        assert!(r2.is_empty());
        println!("Asset-specific contract ignores PMS: OK");
    }

    #[test]
    fn test_transfer_fee_disabled_contract() {
        let store = InMemoryContractStore::new();
        let mut contract = make_transfer_fee_contract(
            ContractScope::Global,
            TransferFeeFormula::PercentageBps { rate_bps: 500 },
        );
        contract.enabled = false;
        store.put_contract(&contract).unwrap();

        let results = evaluate_transfer(&store, "eden", Some("edenite"), Decimal::from(100)).unwrap();
        assert!(results.is_empty());
        println!("Disabled transfer fee contract ignored: OK");
    }

    #[test]
    fn test_transfer_fee_formula_edge_cases() {
        // Zero amount → zero fee
        let fee = evaluate_transfer_formula(
            &TransferFeeFormula::PercentageBps { rate_bps: 500 },
            Decimal::ZERO,
        )
        .unwrap();
        assert_eq!(fee, Decimal::ZERO);
        println!("Zero amount → zero fee: OK");

        // Very small amount → rounded
        let fee = evaluate_transfer_formula(
            &TransferFeeFormula::PercentageBps { rate_bps: 100 }, // 1%
            Decimal::from_str("0.001").unwrap(),
        )
        .unwrap();
        println!("1% of 0.001 = {fee}");
        assert_eq!(fee, Decimal::from_str("0.00001").unwrap());
        println!("Small amount fee rounded correctly: OK");

        // rate_bps > 10000 → error
        let result = evaluate_transfer_formula(
            &TransferFeeFormula::PercentageBps { rate_bps: 15000 },
            Decimal::from(100),
        );
        assert!(result.is_err());
        println!("rate_bps > 10000 rejected: OK");
    }

    // ─── Multi-split tests ──────────────────────────────────────────────

    #[test]
    fn test_transfer_fee_two_splits() {
        let store = InMemoryContractStore::new();
        let contract = Contract {
            contract_id: "eden-split-fee".into(),
            name: "eden-split-fee".into(),
            scope: ContractScope::Ledger(vec!["eden".into()]),
            trigger: ContractTrigger::OnTransfer { asset_id: None },
            actions: vec![ContractAction::TransferFee {
                formula: TransferFeeFormula::PercentageBps { rate_bps: 500 }, // 5%
                splits: vec![
                    TransferFeeSplit {
                        address: "pms1creator".into(),
                        share_bps: 6000,
                    }, // 60%
                    TransferFeeSplit {
                        address: "pms1treasury".into(),
                        share_bps: 4000,
                    }, // 40%
                ],
            }],
            enabled: true,
            version: 1,
        };
        store.put_contract(&contract).unwrap();

        let results = evaluate_transfer(&store, "eden", Some("edenite"), Decimal::from(100)).unwrap();

        println!("Two-split results: {results:?}");
        assert_eq!(results.len(), 2);
        // 5% of 100 = 5 total fee
        // 60% of 5 = 3.0 → creator
        // 40% of 5 = 2.0 → treasury
        assert_eq!(results[0].beneficiary_address, "pms1creator");
        assert_eq!(results[0].fee_amount, Decimal::from(3));
        assert_eq!(results[1].beneficiary_address, "pms1treasury");
        assert_eq!(results[1].fee_amount, Decimal::from(2));
        let total: Decimal = results.iter().map(|r| r.fee_amount).sum();
        assert_eq!(total, Decimal::from(5));
        println!(
            "60/40 split of 5 fee: {} + {} = {}: OK",
            results[0].fee_amount, results[1].fee_amount, total
        );
    }

    #[test]
    fn test_transfer_fee_three_splits_dust_free() {
        let store = InMemoryContractStore::new();
        let contract = Contract {
            contract_id: "three-way-fee".into(),
            name: "three-way-fee".into(),
            scope: ContractScope::Global,
            trigger: ContractTrigger::OnTransfer { asset_id: None },
            actions: vec![ContractAction::TransferFee {
                formula: TransferFeeFormula::PercentageBps { rate_bps: 1000 }, // 10%
                splits: vec![
                    TransferFeeSplit {
                        address: "pms1a".into(),
                        share_bps: 3333,
                    },
                    TransferFeeSplit {
                        address: "pms1b".into(),
                        share_bps: 3333,
                    },
                    TransferFeeSplit {
                        address: "pms1c".into(),
                        share_bps: 3334,
                    },
                ],
            }],
            enabled: true,
            version: 1,
        };
        store.put_contract(&contract).unwrap();

        // 10% of 7 = 0.7 total fee
        // 3333/10000 * 0.7 = 0.23331 → rounded 0.23331
        // 3333/10000 * 0.7 = 0.23331 → rounded 0.23331
        // last = 0.7 - 0.23331 - 0.23331 = 0.23338
        let results = evaluate_transfer(&store, "eden", None, Decimal::from(7)).unwrap();

        println!("Three-split results: {results:?}");
        assert_eq!(results.len(), 3);
        let total: Decimal = results.iter().map(|r| r.fee_amount).sum();
        assert_eq!(
            total,
            Decimal::from_str("0.7").unwrap(),
            "Dust-free: sum of splits must equal total fee exactly"
        );
        println!("Three-way split of 0.7 fee is dust-free: {total}: OK");
    }

    #[test]
    fn test_transfer_fee_single_split_backward_compat() {
        let store = InMemoryContractStore::new();
        store
            .put_contract(&make_transfer_fee_contract(
                ContractScope::Ledger(vec!["eden".into()]),
                TransferFeeFormula::PercentageBps { rate_bps: 500 },
            ))
            .unwrap();

        let results = evaluate_transfer(&store, "eden", Some("edenite"), Decimal::from(100)).unwrap();

        println!("Single split (backward compat) results: {results:?}");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].fee_amount, Decimal::from(5));
        assert_eq!(results[0].beneficiary_address, "pms1creator");
        println!("Single split 100% → {} fee: OK", results[0].fee_amount);
    }

    // ─── Simulation / Dry-run tests ─────────────────────────────────────

    #[test]
    fn test_simulate_transfer_fee() {
        let store = InMemoryContractStore::new();
        let candidate = Contract {
            contract_id: "sim-transfer-fee".into(),
            name: "eden-5pct-fee".into(),
            scope: ContractScope::Ledger(vec!["eden".into()]),
            trigger: ContractTrigger::OnTransfer { asset_id: None },
            actions: vec![ContractAction::TransferFee {
                formula: TransferFeeFormula::PercentageBps { rate_bps: 500 },
                splits: vec![TransferFeeSplit {
                    address: "pms1creator".into(),
                    share_bps: 10_000,
                }],
            }],
            enabled: true,
            version: 1,
        };

        let event = SimulationEvent::Transfer {
            ledger_id: "eden".into(),
            asset_id: Some("edenite".into()),
            transfer_amount: "100".into(),
        };

        let result = simulate_contract(&store, &candidate, &event).unwrap();
        println!("Simulate transfer fee result: {result:?}");

        assert!(result.matched);
        assert!(result.match_reason.is_none());
        assert_eq!(result.transfer_fee_results.len(), 1);
        assert_eq!(result.transfer_fee_results[0].fee_amount, Decimal::from(5));
        assert_eq!(
            result.transfer_fee_results[0].beneficiary_address,
            "pms1creator"
        );
        assert!(result.existing_contract_matches.is_empty());
        println!(
            "Simulate 5% transfer fee on 100 EDN → {} fee: OK",
            result.transfer_fee_results[0].fee_amount
        );
    }

    /// 0.36.0 B1c — un burn de NFT ne déclenche plus aucun contrat. Même avec
    /// un contrat `AccumulateRefund` hérité actif en base (cas du testnet) et un
    /// candidat du même type, la simulation répond « ne se déclenche pas » avec
    /// la raison du retrait, sans aucun crédit.
    #[test]
    fn nft_burn_simulation_credits_nothing_even_with_a_legacy_refund_contract() {
        let legacy = Contract {
            contract_id: "edenite-cube-burn".into(),
            name: "edenite-cube-burn".into(),
            scope: ContractScope::Ledger(vec!["eden".into()]),
            trigger: ContractTrigger::OnNftBurn {
                nft_type: Some("cube".into()),
            },
            actions: vec![ContractAction::AccumulateRefund {
                asset_id: Some("edenite".into()),
                formula: MintFormula::FixedRate {
                    rate_numerator: 1,
                    rate_denominator: 10,
                },
            }],
            enabled: true,
            version: 1,
        };
        let store = InMemoryContractStore::new();
        store.put_contract(&legacy).unwrap();
        let mut candidate = legacy.clone();
        candidate.contract_id = "candidate".into();

        let event = SimulationEvent::NftBurn {
            ledger_id: "eden".into(),
            burner_address: "pms1alice".into(),
            nft_type: Some("cube".into()),
            metadata: None,
            token_count: 5,
        };
        let result = simulate_contract(&store, &candidate, &event).unwrap();
        println!("NFT burn simulation (legacy refund contract present): {result:?}");

        assert!(!result.matched, "nothing fires on an NFT burn");
        assert_eq!(result.match_reason.as_deref(), Some(ON_NFT_BURN_RETIRED));
        assert!(result.burn_results.is_empty(), "no credit may be produced");
        assert!(result.existing_contract_matches.is_empty());
    }

    #[test]
    fn test_simulate_with_existing_contracts() {
        let store = InMemoryContractStore::new();
        // Pre-populate with an existing contract on eden
        let existing = Contract {
            contract_id: "existing-eden-fee".into(),
            name: "existing-eden-fee".into(),
            scope: ContractScope::Ledger(vec!["eden".into()]),
            trigger: ContractTrigger::OnTransfer { asset_id: None },
            actions: vec![ContractAction::TransferFee {
                formula: TransferFeeFormula::PercentageBps { rate_bps: 300 },
                splits: vec![TransferFeeSplit {
                    address: "pms1treasury".into(),
                    share_bps: 10_000,
                }],
            }],
            enabled: true,
            version: 2,
        };
        store.put_contract(&existing).unwrap();

        // Candidate: another fee on eden
        let candidate = Contract {
            contract_id: "new-eden-fee".into(),
            name: "new-eden-fee".into(),
            scope: ContractScope::Ledger(vec!["eden".into()]),
            trigger: ContractTrigger::OnTransfer { asset_id: None },
            actions: vec![ContractAction::TransferFee {
                formula: TransferFeeFormula::PercentageBps { rate_bps: 200 },
                splits: vec![TransferFeeSplit {
                    address: "pms1creator".into(),
                    share_bps: 10_000,
                }],
            }],
            enabled: true,
            version: 1,
        };

        let event = SimulationEvent::Transfer {
            ledger_id: "eden".into(),
            asset_id: None,
            transfer_amount: "100".into(),
        };

        let result = simulate_contract(&store, &candidate, &event).unwrap();
        println!("Simulate with existing contracts: {result:?}");

        assert!(result.matched);
        // Candidate: 2% of 100 = 2
        assert_eq!(result.transfer_fee_results.len(), 1);
        assert_eq!(result.transfer_fee_results[0].fee_amount, Decimal::from(2));
        // Existing contract also matches
        assert_eq!(result.existing_contract_matches.len(), 1);
        assert_eq!(
            result.existing_contract_matches[0].contract_id,
            "existing-eden-fee"
        );
        assert_eq!(result.existing_contract_matches[0].version, 2);
        println!(
            "Candidate fee: {}, existing matches: {}: OK",
            result.transfer_fee_results[0].fee_amount,
            result.existing_contract_matches.len(),
        );
    }

    #[test]
    fn test_simulate_scope_mismatch() {
        let store = InMemoryContractStore::new();
        let candidate = Contract {
            contract_id: "eden-only".into(),
            name: "eden-only-fee".into(),
            scope: ContractScope::Ledger(vec!["eden".into()]),
            trigger: ContractTrigger::OnTransfer { asset_id: None },
            actions: vec![ContractAction::TransferFee {
                formula: TransferFeeFormula::PercentageBps { rate_bps: 500 },
                splits: vec![TransferFeeSplit {
                    address: "pms1a".into(),
                    share_bps: 10_000,
                }],
            }],
            enabled: true,
            version: 1,
        };

        // Event on "main" — scope is "eden" → mismatch
        let event = SimulationEvent::Transfer {
            ledger_id: "main".into(),
            asset_id: None,
            transfer_amount: "100".into(),
        };

        let result = simulate_contract(&store, &candidate, &event).unwrap();
        println!("Scope mismatch result: {result:?}");

        assert!(!result.matched);
        assert!(result.match_reason.as_ref().unwrap().contains("main"));
        assert!(result.transfer_fee_results.is_empty());
        println!("Scope mismatch correctly detected: OK");
    }

    #[test]
    fn test_simulate_trigger_mismatch() {
        let store = InMemoryContractStore::new();
        let candidate = Contract {
            contract_id: "burn-contract".into(),
            name: "burn-contract".into(),
            scope: ContractScope::Global,
            trigger: ContractTrigger::OnTokenBurn {
                asset_id: "usdx".into(),
            },
            actions: vec![ContractAction::EmitEvent {
                event_type: "cube_burned".into(),
            }],
            enabled: true,
            version: 1,
        };

        // Event is Transfer, not TokenBurn
        let event = SimulationEvent::Transfer {
            ledger_id: "main".into(),
            asset_id: None,
            transfer_amount: "100".into(),
        };

        let result = simulate_contract(&store, &candidate, &event).unwrap();
        println!("Trigger mismatch result: {result:?}");

        assert!(!result.matched);
        assert!(result.match_reason.as_ref().unwrap().contains("Transfer"));
        println!("Trigger mismatch correctly detected: OK");
    }

    #[test]
    fn test_simulate_token_burn_mint_native() {
        // OnTokenBurn{edenite} → MintNative R=3/2 : brûler 100 edenite donne
        // 150 PMS natif (voie B). Golden hardcodé (pas re-dérivé).
        let store = InMemoryContractStore::new();
        let candidate = Contract {
            contract_id: "edenite-to-pms".into(),
            name: "edenite-to-pms".into(),
            scope: ContractScope::Global,
            trigger: ContractTrigger::OnTokenBurn {
                asset_id: "edenite".into(),
            },
            actions: vec![ContractAction::MintNative {
                rate_numerator: 3,
                rate_denominator: 2,
            }],
            enabled: true,
            version: 1,
        };

        let event = SimulationEvent::TokenBurn {
            ledger_id: "main".into(),
            asset_id: "edenite".into(),
            burn_amount: "100".into(),
        };

        let result = simulate_contract(&store, &candidate, &event).unwrap();
        println!("TokenBurn (MintNative) simulation result: {result:?}");

        assert!(
            result.matched,
            "OnTokenBurn{{edenite}} matches the edenite burn"
        );
        assert_eq!(
            result.burn_results.len(),
            1,
            "MintNative produces exactly one mint instruction"
        );
        assert_eq!(
            result.burn_results[0].refund_amount,
            Decimal::from(150),
            "100 edenite × 3/2 = 150 PMS"
        );
        assert_eq!(
            result.burn_results[0].asset_id, None,
            "the minted asset is native PMS (None)"
        );
        assert!(
            result.warnings.is_empty(),
            "OnTokenBurn is now implemented — no warning"
        );
        println!(
            "100 edenite burned → {} PMS (R=3/2): OK",
            result.burn_results[0].refund_amount
        );
    }

    #[test]
    fn test_simulate_disabled_candidate_still_evaluated() {
        let store = InMemoryContractStore::new();
        let candidate = Contract {
            contract_id: "disabled-candidate".into(),
            name: "disabled-fee".into(),
            scope: ContractScope::Global,
            trigger: ContractTrigger::OnTransfer { asset_id: None },
            actions: vec![ContractAction::TransferFee {
                formula: TransferFeeFormula::PercentageBps { rate_bps: 1000 },
                splits: vec![TransferFeeSplit {
                    address: "pms1a".into(),
                    share_bps: 10_000,
                }],
            }],
            enabled: false, // Disabled, but simulation should still evaluate
            version: 1,
        };

        let event = SimulationEvent::Transfer {
            ledger_id: "main".into(),
            asset_id: None,
            transfer_amount: "50".into(),
        };

        let result = simulate_contract(&store, &candidate, &event).unwrap();
        println!("Disabled candidate simulation: {result:?}");

        assert!(result.matched);
        assert_eq!(result.transfer_fee_results.len(), 1);
        assert_eq!(result.transfer_fee_results[0].fee_amount, Decimal::from(5)); // 10% of 50
        println!(
            "Disabled candidate force-evaluated: {} fee: OK",
            result.transfer_fee_results[0].fee_amount,
        );
    }

    // ─── 0.38.0 B7d : arithmétique vérifiée ─────────────────────────────

    /// A transfer amount the percentage overflows (`Decimal::MAX × bps`): the
    /// evaluation is an error — before, `amount * rate_bps` panicked (a `500`
    /// on `/v1/tx/prepare`, `/v1/estimate-fee`, send-simple).
    #[test]
    fn an_overflowing_transfer_fee_is_an_error_not_a_panic() {
        let store = InMemoryContractStore::new();
        store
            .put_contract(&make_transfer_fee_contract(
                ContractScope::Ledger(vec!["eden".into()]),
                TransferFeeFormula::PercentageBps { rate_bps: 500 },
            ))
            .unwrap();
        let r = std::panic::catch_unwind(|| evaluate_transfer(&store, "eden", Some("edenite"), Decimal::MAX));
        println!("PercentageBps on Decimal::MAX → {r:?}");
        let r = r.expect("must not panic");
        let e = r.expect_err("must refuse");
        assert!(e.to_string().contains("too large"), "{e}");
        // A normal amount still yields its golden fee.
        let ok = evaluate_transfer(&store, "eden", Some("edenite"), Decimal::from(200)).unwrap();
        assert_eq!(ok[0].fee_amount, Decimal::from(10));
    }

    /// A burn the `MintNative` rate overflows mints nothing (no panic).
    #[test]
    fn an_overflowing_token_burn_mints_nothing() {
        let store = InMemoryContractStore::new();
        store
            .put_contract(&Contract {
                contract_id: "edenite-to-pms".into(),
                name: "edenite-to-pms".into(),
                scope: ContractScope::Global,
                trigger: ContractTrigger::OnTokenBurn {
                    asset_id: "edenite".into(),
                },
                actions: vec![ContractAction::MintNative {
                    rate_numerator: u64::MAX,
                    rate_denominator: 1,
                }],
                enabled: true,
                version: 1,
            })
            .unwrap();
        let r = std::panic::catch_unwind(|| {
            evaluate_token_burn(&store, "main", "8e1burner", "edenite", Decimal::MAX)
        });
        println!("MintNative u64::MAX on Decimal::MAX → {r:?}");
        assert!(r.expect("must not panic").is_empty(), "nothing is minted");
    }

}
