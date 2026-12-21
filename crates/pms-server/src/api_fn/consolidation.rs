//! Admin endpoint for UTXO consolidation.
//!
//! Consolidates many small UTXOs for the coordinator into a single large UTXO
//! via a self-transfer. Combats coordinator UTXO proliferation from fee
//! distribution (each distribution cycle creates new UTXOs).
//!
//! Protected by `require_local_or_admin` middleware (same as all `/admin/*` routes).

use crate::api::AppState;
use crate::api_fn::tx_helpers;
use axum::Json;
use axum::extract::State;
use axum::response::IntoResponse;
use http::StatusCode;
use pms_storage::PutResult;
use pms_types::{Transaction, TxInput, TxOutput};
use pms_types_payload::{PayloadEnvelope, PlainPayload};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;

fn default_max_inputs() -> usize {
    64
}

/// Request body for `POST /admin/consolidate-utxos`.
#[derive(Debug, Deserialize)]
pub struct ConsolidateRequest {
    /// Asset ID to consolidate. `null` = PMS native.
    #[serde(default)]
    pub asset_id: Option<String>,
    /// Maximum number of UTXO inputs per consolidation (default: 64, at most
    /// `[validation].max_inputs`, the consensus cap).
    #[serde(default = "default_max_inputs")]
    pub max_inputs: usize,
}

/// Response for `POST /admin/consolidate-utxos`.
#[derive(Debug, Serialize)]
pub struct ConsolidateResponse {
    pub block_id: String,
    pub consolidated_inputs: usize,
    pub new_utxo_amount: String,
    pub fee: String,
}

/// Résultat d'une consolidation d'adresse.
#[derive(Debug)]
pub(crate) enum ConsolidateOutcome {
    /// Rien à consolider (0 ou 1 UTXO sélectionnable).
    Noop {
        /// UTXOs sélectionnables trouvés.
        utxo_count: usize,
    },
    /// Bloc de self-transfert persisté.
    Consolidated(ConsolidateResponse),
}

/// Consolide jusqu'à `max_inputs` UTXOs de `address` (asset `asset_id`) en un
/// seul, par un self-transfert signé par `signer` — la clé qui possède cette
/// adresse : l'identité du nœud (signataire abstrait, B4c) ou un shard de frais.
///
/// Partagée par `POST /admin/consolidate-utxos` (wallet du nœud) et par la
/// tâche de fond (nœud + shards du Coordinator, 0.36.0 B1e). La sélection est
/// **bornée** : `utxos_for_selection` ne parcourt qu'au plus `4 × max_inputs`
/// UTXOs (≥ 256) et écarte les UTXOs verrouillés dans le temps. Avant B1e,
/// `select_utxos` avec une cible `Decimal::MAX` ratait toujours son chemin
/// rapide et parcourait TOUTE l'adresse — des millions d'UTXOs pour le
/// Coordinator.
pub(crate) async fn consolidate_address(
    state: &AppState,
    signer: &dyn pms_wallet::BlockSigner,
    address: &str,
    asset_id: &Option<String>,
    max_inputs: usize,
) -> Result<ConsolidateOutcome, (StatusCode, String)> {
    // Never above the consensus cap (0.38.0 B7d): a larger consolidation
    // would be refused by `persist_block`.
    let max_inputs = max_inputs.clamp(2, state.settings.validation.max_inputs.max(2));
    let adapter = state.srv.adapter_arc();

    // Cible nulle : la sélection s'arrête dès `max_inputs` UTXOs retenus (une
    // cible `MAX` ne déclenchait jamais la sortie anticipée et lisait jusqu'à
    // `4 × max_inputs` entrées pour en garder `max_inputs`).
    let (mut selected, _) = adapter
        .utxos_for_selection(address, asset_id, Decimal::ZERO, max_inputs)
        .await;
    selected.truncate(max_inputs);
    if selected.len() <= 1 {
        return Ok(ConsolidateOutcome::Noop {
            utxo_count: selected.len(),
        });
    }

    let actual_sum: Decimal = selected.iter().map(|(_, _, amt)| amt).sum();

    // NOTE : la consolidation paie son frais DANS l'asset consolidé (l'output
    // de frais porte `asset_id`), pas en PMS natif. C'est une exception
    // assumée au « le gas se paie en PMS » : la transaction est un
    // self-transfert du coordinateur, la conservation per-asset tient, et
    // prélever en PMS obligerait à sélectionner des UTXOs PMS pour une
    // opération de maintenance interne. L'assiette est donc bien `actual_sum`
    // dans l'asset consolidé — voir `pms-spec-gas-sponsorship.md` §13.
    let fee_policy = tx_helpers::load_fee_policy(&state.store);
    let fee_dec = tx_helpers::compute_protocol_fee(&fee_policy, actual_sum);
    if actual_sum <= fee_dec {
        return Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("total UTXO value {actual_sum} is less than or equal to the fee {fee_dec}"),
        ));
    }
    let consolidation_amount = actual_sum - fee_dec;

    let tx_inputs: Vec<TxInput> = selected
        .into_iter()
        .map(|(out, _, _)| TxInput { out })
        .collect();
    let input_count = tx_inputs.len();

    let mut tx_outputs = vec![TxOutput::new(
        address.to_string(),
        consolidation_amount.to_string(),
        asset_id.clone(),
    )];
    if fee_dec > Decimal::ZERO {
        let admin_addr = state
            .settings
            .admin
            .wallet_addresses
            .first()
            .cloned()
            .or_else(|| state.settings.fees.treasury_addresses.first().cloned())
            .ok_or((
                StatusCode::INTERNAL_SERVER_ERROR,
                "no admin wallet configured for fees".to_string(),
            ))?;
        tx_outputs.push(TxOutput::new(admin_addr, fee_dec.to_string(), asset_id.clone()));
    }

    let unsigned_tx = Transaction {
        inputs: tx_inputs,
        outputs: tx_outputs,
        fee: fee_dec.to_string(),
        unlocks: vec![],
    };
    let tx_hash = unsigned_tx
        .signing_message(&state.settings.network.network_id)
        .map_err(|e| internal("tx hash failed", e))?;
    let signature_b64 = signer
        .sign(&tx_hash)
        .map_err(|e| internal("signing failed", format!("{e:?}")))?;
    let signed_tx = Transaction {
        unlocks: tx_helpers::replicate_unlocks(
            signer.public_key_hex(),
            &signature_b64,
            unsigned_tx.inputs.len(),
        ),
        ..unsigned_tx
    };

    // Self-transfert du coordinateur : payload en clair.
    let payload = Some(PayloadEnvelope::Plain(PlainPayload::TxUtxo(signed_tx)));
    let settings = &*state.settings;
    let parents = tx_helpers::get_block_parents(&state.store, settings)
        .await
        .map_err(|e| (StatusCode::SERVICE_UNAVAILABLE, e))?;
    // Le BLOC est signé par le nœud (single-writer) ; les unlocks par `wallet`.
    let wb = tx_helpers::forge_and_sign_block(payload, parents, &adapter, &state.node_wallet, settings, None)
        .await
        .map_err(|e| internal("block forge failed", e))?;

    match tx_helpers::persist_and_broadcast(state, &wb).await {
        Ok(PutResult::Inserted) => {
            // Plain payload — UTXO delta already applied in persist_block.
            // Do NOT call apply_utxo_delta for plain payloads (v0.6.4 critical pattern).
            tx_helpers::accumulate_tx_fee(state, fee_dec).await;
            tracing::info!(
                ledger = %state.ledger_id,
                address = %address,
                block_id = %wb.id,
                inputs = input_count,
                amount = %consolidation_amount,
                fee = %fee_dec,
                "UTXO consolidation complete"
            );
            Ok(ConsolidateOutcome::Consolidated(ConsolidateResponse {
                block_id: wb.id,
                consolidated_inputs: input_count,
                new_utxo_amount: consolidation_amount.to_string(),
                fee: fee_dec.to_string(),
            }))
        }
        Ok(PutResult::AlreadyExists) => Err((StatusCode::CONFLICT, "block already exists".into())),
        Ok(PutResult::Rejected(reason)) => Err((StatusCode::BAD_REQUEST, format!("rejected: {reason}"))),
        Err(e) => Err(internal("persist failed", e)),
    }
}

/// Erreur interne d'une consolidation : `500` et le contexte.
fn internal(ctx: &str, e: impl std::fmt::Display) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, format!("{ctx}: {e}"))
}

/// `POST /admin/consolidate-utxos` — consolide les UTXOs du wallet du nœud
/// (voir [`consolidate_address`]).
pub async fn admin_consolidate_utxos(
    State(state): State<AppState>,
    Json(req): Json<ConsolidateRequest>,
) -> impl IntoResponse {
    let address = state.node_wallet.get_address(&state.settings.address.hrp);
    match consolidate_address(&state, &*state.node_wallet, &address, &req.asset_id, req.max_inputs).await {
        Ok(ConsolidateOutcome::Noop { utxo_count }) => (
            StatusCode::OK,
            Json(json!({
                "status": "noop",
                "message": "nothing to consolidate (0 or 1 UTXOs found)",
                "utxo_count": utxo_count
            })),
        ),
        Ok(ConsolidateOutcome::Consolidated(resp)) => (StatusCode::CREATED, Json(json!(resp))),
        Err((status, error)) => (status, Json(json!({ "error": error }))),
    }
}
