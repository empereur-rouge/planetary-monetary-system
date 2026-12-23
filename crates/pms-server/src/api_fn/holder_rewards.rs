//! Routes des politiques de récompense aux détenteurs (0.40.0 B3b).
//!
//! Le `creator` d'un actif custom inscrit la politique de son actif sans
//! confier sa clé : `prepare` renvoie le message canonique à signer (aucun
//! bloc), puis `policy` forge le bloc `HolderRewardPolicySet` avec la
//! signature. Le consensus revérifie tout (interrupteur, couloir, signature à
//! la version courante, `creator`) — cf. `pms-core/src/net_adapter/holder_rewards.rs`.
//! La lecture (`GET /v1/holder-rewards/{asset_id}`) est publique, comme la
//! politique de sponsorisation : un détenteur doit savoir ce qu'il recevra
//! avant de bloquer.
//!
//! La politique du PMS natif ne passe pas par ici : c'est une config du ledger
//! main (`ConfigUpdate::SetNativeHolderRewardPolicy`, gouvernance Constitution).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use pms_config::{Feature, HolderRewardPolicy, HolderRewardSchedule, RuntimeConfig};
use pms_storage::ConfigStorage;
use pms_types::{PlainPayload, TokenMetadata};
use serde::Deserialize;
use serde_json::json;

use crate::api::AppState;
use crate::api_error::ApiError;
use crate::api_fn::market::{forge_persist_plain, resolve_authorization, resolve_meta_or_404};

/// Politique demandée. Les montants sont normalisés vers la forme canonique
/// que signe le `creator` (`"1000.50"` → `"1000.5"`).
#[derive(Debug, Clone, Deserialize)]
pub struct HolderRewardPolicyInput {
    /// Récompense par période, en points de base du montant bloqué.
    pub rate_bps: u32,
    /// Longueur d'une période, en jours du DAG.
    pub period_days: u32,
    /// Plus grand total versé par période.
    pub period_budget: String,
    /// Plus petit blocage qui compte.
    pub min_lock_amount: String,
}

/// Corps de `POST /v1/holder-rewards/policy/prepare`.
#[derive(Debug, Deserialize)]
pub struct HolderRewardPolicyChangeRequest {
    /// Actif custom visé.
    pub asset_id: String,
    /// Nouvelle politique ; absente ou `null` = l'arrêter à la fin de la
    /// période en cours.
    #[serde(default)]
    pub policy: Option<HolderRewardPolicyInput>,
    /// Dernier jour du DAG où l'autorisation vaudra (signé). Absent = le jour
    /// du DAG courant + [`DEFAULT_VALIDITY_DAYS`] ; `policy` doit reprendre la
    /// valeur que `prepare` a renvoyée.
    #[serde(default)]
    pub valid_until_day: Option<u64>,
}

/// Validité par défaut d'une autorisation, en jours du DAG.
pub const DEFAULT_VALIDITY_DAYS: u64 = 7;

/// Corps de `POST /v1/holder-rewards/policy` : le changement et son
/// autorisation — la clé privée custodiée du `creator` (le serveur signe ;
/// refusée en mode restreint) ou une signature pré-calculée.
#[derive(Debug, Deserialize)]
pub struct HolderRewardPolicySetRequest {
    /// Le changement (celui du `prepare`).
    #[serde(flatten)]
    pub change: HolderRewardPolicyChangeRequest,
    /// Voie custodiale : clé privée base64 du `creator`.
    #[serde(default)]
    pub authorizer_private_key_b64: Option<String>,
    /// Voie pré-signée : clé publique sec1 hex du `creator`.
    #[serde(default)]
    pub auth_pubkey_hex: Option<String>,
    /// Voie pré-signée : signature base64 du `message_hex` du `prepare`.
    #[serde(default)]
    pub auth_signature_b64: Option<String>,
}

/// Changement résolu et son message d'autorisation. Partagé par `prepare` et
/// `policy` : le message distribué est structurellement celui que `policy`
/// fait vérifier.
struct Resolved {
    meta: TokenMetadata,
    policy: Option<HolderRewardPolicy>,
    schedule: HolderRewardSchedule,
    chain_day: u64,
    valid_until_day: u64,
    message_hex: String,
}

/// Config du ledger servi (celle que le consensus lira).
fn ledger_config(state: &AppState) -> Result<RuntimeConfig, ApiError> {
    state.store.get_runtime_config().map_err(|e| ApiError::StorageError {
        reason: format!("runtime config: {e}"),
    })
}

/// L'interrupteur `holder_rewards` du ledger servi : `3073` sous
/// `closed_loop`, `3074` éteint.
fn require_switch(cfg: &RuntimeConfig) -> Result<(), ApiError> {
    let feature = Feature::HolderRewards.as_str();
    if cfg.is_closed_loop() {
        return Err(ApiError::FeatureForbidden { feature });
    }
    if !cfg.features.get(Feature::HolderRewards) {
        return Err(ApiError::FeatureDisabled { feature });
    }
    Ok(())
}

/// L'état des récompenses du moteur ne répond pas.
fn unavailable(e: anyhow::Error) -> ApiError {
    ApiError::StorageError {
        reason: format!("holder rewards: {e}"),
    }
}

/// Calendrier de `asset_id` (`None` = PMS natif) dans l'état RAM du moteur,
/// celui que le consensus lit (RocksDB peut être en retard) ; vide s'il
/// n'existe pas.
fn stored_schedule(state: &AppState, asset_id: Option<&str>) -> Result<HolderRewardSchedule, ApiError> {
    state
        .srv
        .adapter_arc()
        .holder_reward_schedule(asset_id)
        .map(Option::unwrap_or_default)
        .map_err(unavailable)
}

/// Normalise et vérifie la politique demandée (forme, puis couloir sur la
/// supply en circulation de l'actif) — les mêmes fonctions que le consensus.
async fn checked_policy(
    state: &AppState,
    cfg: &RuntimeConfig,
    asset_id: &str,
    input: Option<&HolderRewardPolicyInput>,
) -> Result<Option<HolderRewardPolicy>, ApiError> {
    let Some(input) = input else {
        return Ok(None);
    };
    let amount = |field: &'static str, raw: &str| {
        pms_config::canonical_holder_reward_amount(raw).ok_or_else(|| ApiError::InvalidField {
            field,
            reason: format!("not a decimal: {raw:?}"),
        })
    };
    let policy = HolderRewardPolicy {
        rate_bps: input.rate_bps,
        period_days: input.period_days,
        period_budget: amount("period_budget", &input.period_budget)?,
        min_lock_amount: amount("min_lock_amount", &input.min_lock_amount)?,
    };
    policy.validate().map_err(|reason| ApiError::InvalidField {
        field: "policy",
        reason,
    })?;
    let Some(corridor) = cfg.holder_rewards_corridor.as_ref() else {
        return Err(ApiError::HolderRewardPolicyOutsideCorridor {
            reason: "no corridor governed on this ledger".into(),
        });
    };
    let (supply, _) = state
        .srv
        .adapter_arc()
        .circulating_supply_by_asset(Some(asset_id))
        .await;
    corridor
        .admits(&policy, supply)
        .map_err(|reason| ApiError::HolderRewardPolicyOutsideCorridor { reason })?;
    Ok(Some(policy))
}

async fn resolve(state: &AppState, req: &HolderRewardPolicyChangeRequest) -> Result<Resolved, ApiError> {
    let cfg = ledger_config(state)?;
    require_switch(&cfg)?;
    let meta = resolve_meta_or_404(state, &req.asset_id)?;
    let policy = checked_policy(state, &cfg, &req.asset_id, req.policy.as_ref()).await?;
    let chain_day = match state.srv.adapter_arc().chain_day() {
        Some(day) if day > 0 => day,
        _ => {
            return Err(ApiError::HolderRewardPolicyRejected {
                reason: "no DAG day yet on this ledger".into(),
            });
        }
    };
    let valid_until_day = req
        .valid_until_day
        .unwrap_or_else(|| chain_day.saturating_add(DEFAULT_VALIDITY_DAYS));
    if valid_until_day < chain_day {
        return Err(ApiError::InvalidField {
            field: "valid_until_day",
            reason: format!("must be >= the current DAG day {chain_day}"),
        });
    }
    let schedule = stored_schedule(state, Some(&req.asset_id))?;
    let message_hex = pms_types::holder_reward_policy_signing_message(
        &state.settings.network.network_id,
        &state.ledger_id,
        &req.asset_id,
        policy.as_ref(),
        valid_until_day,
        schedule.version,
    );
    Ok(Resolved {
        meta,
        policy,
        schedule,
        chain_day,
        valid_until_day,
        message_hex,
    })
}

/// `POST /v1/holder-rewards/policy/prepare` — message canonique que le
/// `creator` doit signer, la version qu'il engage et le jour où le changement
/// prendrait effet s'il était inscrit aujourd'hui. Aucun bloc.
pub async fn policy_prepare(
    State(state): State<AppState>,
    Json(req): Json<HolderRewardPolicyChangeRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let r = resolve(&state, &req).await?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "asset_id": req.asset_id,
            "creator": r.meta.creator,
            "current_version": r.schedule.version,
            "policy": r.policy,
            "chain_day": r.chain_day,
            "valid_until_day": r.valid_until_day,
            "effective_day": r.schedule.next_boundary(r.chain_day),
            "message_hex": r.message_hex,
        })),
    ))
}

/// `POST /v1/holder-rewards/policy` — inscrit le changement, autorisé par la
/// signature du `creator`. Le consensus revérifie tout ; un refus garde son
/// code stable (`3073`, `3074`, `3085`, `3086`, `4001`, `1050`).
pub async fn policy_set(
    State(state): State<AppState>,
    Json(req): Json<HolderRewardPolicySetRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let r = resolve(&state, &req.change).await?;
    let (auth_pubkey_hex, auth_signature_b64) = resolve_authorization(
        req.authorizer_private_key_b64.as_deref(),
        req.auth_pubkey_hex.as_deref(),
        req.auth_signature_b64.as_deref(),
        &r.message_hex,
        &r.meta.creator,
        "asset creator",
        state.is_restricted(),
    )?;
    // Une signature pré-calculée qui ne porte pas sur le message COURANT (rejeu
    // d'une autorisation consommée, message d'une autre version) est refusée
    // ici, sans forger de bloc. Le consensus refait le contrôle, et juge seul
    // que la clé est celle du `creator`.
    pms_core::validations::signature::verify_detached_signature(
        r.message_hex.as_bytes(),
        &auth_pubkey_hex,
        &auth_signature_b64,
    )
    .map_err(|e| ApiError::SignatureMismatch {
        reason: format!("holder reward policy authorization: {e}"),
    })?;
    let payload = PlainPayload::HolderRewardPolicySet {
        asset_id: req.change.asset_id.clone(),
        day: r.chain_day,
        valid_until_day: r.valid_until_day,
        policy: r.policy.clone(),
        auth_pubkey_hex,
        auth_signature_b64,
    };
    let block_id = forge_persist_plain(&state, payload, "HolderRewardPolicySet").await?;
    let schedule = stored_schedule(&state, Some(&req.change.asset_id))?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "status": "ok",
            "asset_id": req.change.asset_id,
            "policy": r.policy,
            "version": schedule.version,
            "effective_day": schedule.pending.as_ref().map(|p| p.effective_day),
            "block_id": block_id,
        })),
    ))
}

/// Clôtures montrées par les lectures (les plus récentes).
pub const CLOSURES_SHOWN: usize = 10;

/// Vue publique de la politique de `asset_id` (`None` = PMS natif) : calendrier
/// (en vigueur, en attente), politique du jour courant du DAG, couloir et
/// interrupteur du ledger, dernières clôtures, dus non réglés.
fn policy_view(state: &AppState, asset_id: Option<&str>) -> Result<serde_json::Value, ApiError> {
    let cfg = ledger_config(state)?;
    let adapter = state.srv.adapter_arc();
    let schedule = stored_schedule(state, asset_id)?;
    let chain_day = adapter.chain_day().unwrap_or(0);
    let in_force = (chain_day > 0).then(|| schedule.effective_on(chain_day)).flatten();
    let period = in_force.as_ref().and_then(|a| a.period_of(chain_day));
    let closures = adapter.holder_reward_closures(asset_id, CLOSURES_SHOWN).map_err(unavailable)?;
    let (due_count, outstanding) = adapter.holder_reward_outstanding(asset_id).map_err(unavailable)?;
    Ok(json!({
        "asset_id": asset_id,
        "switch": cfg.features.get(Feature::HolderRewards),
        "forbidden_by_profile": cfg.is_closed_loop(),
        "corridor": cfg.holder_rewards_corridor,
        "chain_day": chain_day,
        "version": schedule.version,
        "active": schedule.active,
        "pending": schedule.pending,
        "in_force": in_force,
        "current_period": period,
        "closures": closures,
        "outstanding": { "dues": due_count, "amount": outstanding.normalize().to_string() },
    }))
}

/// `GET /v1/holder-rewards/{asset_id}` — politique d'un actif custom (cf.
/// `policy_view`) et son `creator`. Public : un détenteur doit savoir ce
/// qu'il recevra avant de bloquer.
pub async fn get_policy(
    State(state): State<AppState>,
    Path(asset_id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let meta = resolve_meta_or_404(&state, &asset_id)?;
    let mut view = policy_view(&state, Some(&asset_id))?;
    view["creator"] = json!(meta.creator);
    Ok((StatusCode::OK, Json(view)))
}

/// `GET /v1/holder-rewards` — politique du PMS natif (cf. `policy_view`) et la
/// politique votée par la gouvernance du ledger main (`native_holder_rewards`),
/// dont le calendrier porte l'effet. Public.
pub async fn get_native_policy(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    let mut view = policy_view(&state, None)?;
    view["voted"] = json!(ledger_config(&state)?.native_holder_rewards);
    Ok((StatusCode::OK, Json(view)))
}

/// Plus d'entrées rendues par liste par `GET /v1/wallet/{address}/holder-rewards`.
pub const WALLET_ENTRIES_SHOWN: usize = 1000;

/// `GET /v1/wallet/{address}/holder-rewards` — blocages indexés et dus non
/// réglés de l'identité de `address`, tous actifs, au plus
/// [`WALLET_ENTRIES_SHOWN`] de chaque (`truncated` le dit). Lecture de
/// propriétaire sous `closed_loop` (même garde que les autres
/// `/v1/wallet/{address}/…`).
pub async fn get_wallet_rewards(
    State(state): State<AppState>,
    Path(address): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let adapter = state.srv.adapter_arc();
    let mut locks = adapter.holder_reward_locks_of(&address).map_err(unavailable)?;
    let mut dues = adapter.holder_reward_dues(None, Some(&address)).map_err(unavailable)?;
    let truncated = locks.len() > WALLET_ENTRIES_SHOWN || dues.len() > WALLET_ENTRIES_SHOWN;
    locks.truncate(WALLET_ENTRIES_SHOWN);
    dues.truncate(WALLET_ENTRIES_SHOWN);
    Ok((
        StatusCode::OK,
        Json(json!({
            "address": address,
            "chain_day": adapter.chain_day().unwrap_or(0),
            "locks": locks,
            "dues": dues,
            "truncated": truncated,
        })),
    ))
}
