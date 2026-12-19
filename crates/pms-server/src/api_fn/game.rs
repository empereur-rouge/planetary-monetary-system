//! Routes du règlement des gains de jeu (0.36.0 B1).
//!
//! Le service de jeu (`edenite-pms`) règle ses gains par lots : il demande le
//! message à signer (`prepare`), le signe avec sa clé de service, puis soumet
//! le lot (`settle`). Le moteur forge le bloc `GameSettle` (signé par le
//! Coordinator) ; le consensus vérifie la clé, la signature, le jour du DAG, le
//! budget et les plafonds (cf. `pms-core/src/net_adapter/game_settlement.rs`).
//! `budget` renvoie la politique et ce qui reste du budget du jour.
//!
//! Clé API requise ; une clé de scope `/v1/game` n'atteint que ces routes.

use axum::Json;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use pms_config::Feature;
use pms_storage::ConfigStorage;
use pms_types::{PlainPayload, TxOutput};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::json;

use crate::api::AppState;
use crate::api_error::ApiError;
use crate::api_fn::market::forge_persist_plain;

/// Un paiement demandé : l'actif est celui du lot.
#[derive(Debug, Deserialize)]
pub struct Payout {
    /// Adresse du joueur (forme dépensable : bech32m ou clé publique hex).
    pub address: String,
    /// Montant, décimal > 0.
    pub amount: String,
}

/// Corps de `POST /v1/game/settle/prepare`.
#[derive(Debug, Deserialize)]
pub struct SettlePrepareRequest {
    /// Actif custom réglé.
    pub asset_id: String,
    /// Identifiant du lot, choisi par le service (≤ 64 caractères).
    pub batch_id: String,
    /// Paiements.
    pub payouts: Vec<Payout>,
}

/// Corps de `POST /v1/game/settle`.
#[derive(Debug, Deserialize)]
pub struct SettleRequest {
    /// Actif custom réglé.
    pub asset_id: String,
    /// Identifiant du lot (celui du `prepare`).
    pub batch_id: String,
    /// Jour du DAG renvoyé par le `prepare`.
    pub day: u64,
    /// Paiements (les mêmes que ceux du `prepare`).
    pub payouts: Vec<Payout>,
    /// Clé publique secp256k1 (hex SEC1) du service.
    pub service_pubkey_hex: String,
    /// Signature ECDSA (base64 DER) du message du `prepare`.
    pub service_signature_b64: String,
}

/// Query de `GET /v1/game/budget`.
#[derive(Debug, Deserialize)]
pub struct BudgetQuery {
    /// Actif dont on veut la politique.
    pub asset_id: String,
}

/// Les paiements, en outputs de l'actif du lot ; refuse une adresse non
/// dépensable ou un montant illisible avant de signer ou de forger.
fn outputs_of(asset_id: &str, payouts: &[Payout]) -> Result<Vec<TxOutput>, ApiError> {
    if payouts.is_empty() {
        return Err(ApiError::InvalidField {
            field: "payouts",
            reason: "at least one payout".into(),
        });
    }
    payouts
        .iter()
        .map(|p| {
            crate::api_fn::recipient::validate_recipient_address(&p.address)?;
            let amount = crate::api_fn::custodial::parse_positive_amount(p.amount.trim())?;
            Ok(TxOutput::new(
                p.address.clone(),
                amount.normalize().to_string(),
                Some(asset_id.to_string()),
            ))
        })
        .collect()
}

/// L'interrupteur `game_settlement` du ledger servi (celui que le consensus
/// lira) — pas celui du main : les interrupteurs sont par ledger.
fn require_game_switch(state: &AppState) -> Result<(), ApiError> {
    let on = state
        .store
        .get_runtime_config()
        .map(|c| c.features.get(Feature::GameSettlement))
        .unwrap_or(false);
    if on {
        Ok(())
    } else {
        Err(ApiError::FeatureDisabled {
            feature: Feature::GameSettlement.as_str(),
        })
    }
}

fn current_day(state: &AppState) -> Result<u64, ApiError> {
    match state.srv.adapter_arc().chain_day() {
        Some(day) if day > 0 => Ok(day),
        _ => Err(ApiError::Conflict("no DAG day yet on this ledger".into())),
    }
}

/// `POST /v1/game/settle/prepare` — message à signer pour un lot, sans rien
/// forger. Le `day` renvoyé doit être repris tel quel dans `settle`.
pub async fn settle_prepare(
    State(state): State<AppState>,
    Json(req): Json<SettlePrepareRequest>,
) -> Result<impl IntoResponse, ApiError> {
    require_game_switch(&state)?;
    let outputs = outputs_of(&req.asset_id, &req.payouts)?;
    let day = current_day(&state)?;
    let message_hex = pms_types::game_settle_signing_message(
        &state.settings.network.network_id,
        &state.ledger_id,
        &req.asset_id,
        &req.batch_id,
        day,
        &outputs,
    );
    Ok(Json(json!({
        "ledger_id": state.ledger_id,
        "asset_id": req.asset_id,
        "batch_id": req.batch_id,
        "day": day,
        "message_hex": message_hex,
    })))
}

/// `POST /v1/game/settle` — forge le bloc `GameSettle` d'un lot signé.
/// `201 {block_id}` ; refus du consensus en codes stables (`5041`, `5042`,
/// `3050`, `1050`, `4001`, `3074`).
pub async fn settle(
    State(state): State<AppState>,
    Json(req): Json<SettleRequest>,
) -> Result<impl IntoResponse, ApiError> {
    require_game_switch(&state)?;
    let outputs = outputs_of(&req.asset_id, &req.payouts)?;
    let payload = PlainPayload::GameSettle {
        asset_id: req.asset_id.clone(),
        batch_id: req.batch_id.clone(),
        day: req.day,
        outputs,
        service_pubkey_hex: req.service_pubkey_hex,
        service_signature_b64: req.service_signature_b64,
    };
    let block_id = forge_persist_plain(&state, payload, "GameSettle").await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "status": "settled",
            "ledger_id": state.ledger_id,
            "asset_id": req.asset_id,
            "batch_id": req.batch_id,
            "block_id": block_id,
        })),
    ))
}

/// `GET /v1/game/budget?asset_id=` — politique de l'actif et reste du budget
/// du jour du DAG. Le total créé est celui que le consensus compare au budget
/// (RAM, puis RocksDB pour un jour pas encore chargé) ; un lot en cours de
/// validation peut encore le changer — le consensus tranche.
pub async fn budget(
    State(state): State<AppState>,
    Query(q): Query<BudgetQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let cfg = state.store.get_runtime_config().map_err(|e| ApiError::StorageError {
        reason: format!("runtime config: {e}"),
    })?;
    let policy = cfg.game_settlement.get(&q.asset_id).ok_or_else(|| ApiError::NotFound {
        kind: "game policy",
        id: q.asset_id.clone(),
    })?;
    let day = state.srv.adapter_arc().chain_day().unwrap_or(0);
    let emitted = state
        .srv
        .adapter_arc()
        .game_emitted(day, &q.asset_id)
        .map_err(|e| ApiError::StorageError {
            reason: format!("game day total: {e}"),
        })?;
    let budget = policy.daily_budget();
    Ok(Json(json!({
        "ledger_id": state.ledger_id,
        "asset_id": q.asset_id,
        "enabled": cfg.features.get(Feature::GameSettlement),
        "day": day,
        "daily_budget": budget.to_string(),
        "emitted": emitted.normalize().to_string(),
        "remaining": (budget - emitted).max(Decimal::ZERO).normalize().to_string(),
        "max_per_output": policy.max_per_output().to_string(),
        "max_outputs_per_batch": policy.max_outputs_per_batch,
        "max_per_wallet_per_day": policy.max_per_wallet_per_day().to_string(),
        "service_keys": policy.service_keys,
    })))
}
