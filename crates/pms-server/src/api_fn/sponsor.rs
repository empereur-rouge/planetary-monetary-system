//! Politique de sponsorisation du gaz par l'émetteur (protocole 2.9, phase 1).
//!
//! Un token custom peut déclarer QUI paie son gaz : l'utilisateur, ou un pool
//! approvisionné par l'émetteur. Ce module porte la **politique** (registre) ;
//! le pool et sa consommation arrivent en phase 2.
//!
//! - `POST /v1/sponsor/policy/prepare` — message canonique à signer
//! - `POST /v1/sponsor/policy` — applique le changement
//!
//! **Autorisé par la signature du `creator`**, jamais par le token admin : la
//! politique engage l'argent du pool, qui appartient à celui qui l'approvisionne.
//! Modèle repris de `RoyaltyUpdate` (protocole 2.7) — signature détachée
//! vérifiée au consensus, compteur `sponsor_version` monotone anti-rejeu.

use crate::api::AppState;
use crate::api_error::ApiError;
use crate::api_fn::market::{forge_persist_plain, resolve_meta};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use pms_storage::ConfigStorage;
use pms_types::{GasSponsorMode, PlainPayload, SponsorLimits, TokenMetadata};
use serde::Deserialize;
use serde_json::json;

/// Champs de sponsorisation acceptés **à la création** d'un asset.
///
/// Mutualisé par les quatre endpoints de création (token/SFT × admin/custodial)
/// via `#[serde(flatten)]` : un champ ajouté ici apparaît partout d'un coup,
/// sans qu'un des quatre puisse dériver silencieusement.
#[derive(Debug, Default, Deserialize)]
pub struct SponsorPolicyInput {
    /// Qui paie le gaz. Absent ⇒ [`GasSponsorMode::Disabled`].
    #[serde(default)]
    pub gas_sponsor_mode: Option<GasSponsorMode>,
    /// Prix déclaré d'une unité, en PMS. Absent ⇒ pas de composante proportionnelle.
    #[serde(default)]
    pub gas_rate: Option<String>,
    /// Garde-fous anti-vidange. Absent ⇒ aucune limite.
    #[serde(default)]
    pub sponsor_limits: Option<SponsorLimits>,
}

/// Valide format + **couloir gouverné** d'une politique de sponsorisation.
///
/// Le format (`validate_sponsor_fields`) est un invariant partagé avec le
/// registre et le consensus. Le couloir `[gas_rate_min, gas_rate_max]` vient de
/// la `RuntimeConfig` : c'est un paramètre de gouvernance, vérifié à l'ÉCRITURE
/// d'une politique et jamais à la lecture — resserrer le couloir n'invalide donc
/// pas rétroactivement les registres existants.
pub fn validate_sponsor_policy(
    state: &AppState,
    gas_rate: Option<&str>,
    sponsor_limits: Option<&SponsorLimits>,
) -> Result<(), ApiError> {
    let field = |e: String| ApiError::InvalidField {
        field: "sponsor",
        reason: e,
    };
    let rate = pms_types::validate_sponsor_fields(gas_rate, sponsor_limits).map_err(field)?;
    state
        .store
        .get_runtime_config()
        .unwrap_or_default()
        .check_gas_rate_corridor(rate)
        .map_err(field)
}

impl SponsorPolicyInput {
    /// Valide la politique fournie à la création d'un asset. Méthode plutôt que
    /// fonction à 3 arguments : les 4 endpoints de création n'ont plus à
    /// dépaqueter les mêmes champs dans le même ordre, et un cinquième ne peut
    /// pas se tromper d'argument.
    pub fn validate(&self, state: &AppState) -> Result<(), ApiError> {
        validate_sponsor_policy(state, self.gas_rate.as_deref(), self.sponsor_limits.as_ref())
    }
}

/// Deltas sur la politique courante (partagé par prepare + update).
///
/// Deltas et non valeurs absolues, comme `RoyaltyUpdate` : un champ omis est
/// CONSERVÉ. Avec des valeurs absolues, omettre `sponsor_limits` effacerait tous
/// les garde-fous — un oubli d'appelant ouvrirait le pool au spam. Effacer un
/// champ exige donc un `clear_*` explicite.
#[derive(Debug, Deserialize)]
pub struct SponsorPolicyChangeRequest {
    pub asset_id: String,
    #[serde(default)]
    pub gas_sponsor_mode: Option<GasSponsorMode>,
    #[serde(default)]
    pub gas_rate: Option<String>,
    #[serde(default)]
    pub sponsor_limits: Option<SponsorLimits>,
    /// Efface `gas_rate` (retour au plancher réseau seul).
    #[serde(default)]
    pub clear_gas_rate: bool,
    /// Efface TOUS les garde-fous. À n'utiliser qu'en connaissance de cause.
    #[serde(default)]
    pub clear_limits: bool,
}

/// Requête `POST /v1/sponsor/policy` : deltas + **autorisation** — soit la clé
/// privée custodiée du `creator` (le serveur signe), soit une signature
/// pré-calculée (le coordinateur ne voit jamais la clé).
#[derive(Debug, Deserialize)]
pub struct SponsorPolicyUpdateRequest {
    #[serde(flatten)]
    pub change: SponsorPolicyChangeRequest,
    /// Voie custodiale : clé privée base64 du `creator`.
    #[serde(default)]
    pub authorizer_private_key_b64: Option<String>,
    /// Voie pré-signée : pubkey sec1 hex du `creator`.
    #[serde(default)]
    pub auth_pubkey_hex: Option<String>,
    /// Voie pré-signée : signature base64 sur `sponsor_policy_update_signing_message`.
    #[serde(default)]
    pub auth_signature_b64: Option<String>,
}

/// Politique résolue (courante + deltas) et son message d'autorisation.
struct ResolvedChange {
    current: TokenMetadata,
    mode: Option<GasSponsorMode>,
    gas_rate: Option<String>,
    limits: Option<SponsorLimits>,
    /// Message canonique à signer, lié à `current.sponsor_version`.
    message_hex: String,
}

/// Résout la nouvelle politique absolue et le message d'autorisation
/// correspondant. **Partagé par `prepare` et `update`** : c'est ce qui rend
/// structurellement impossible que le message distribué par `prepare` diffère de
/// celui que `update` fait vérifier. Deux call sites jumeaux ne le garantissaient
/// que par coïncidence.
fn resolve_change(
    state: &AppState,
    req: &SponsorPolicyChangeRequest,
) -> Result<ResolvedChange, ApiError> {
    let current = crate::api_fn::market::resolve_meta_or_404(state, &req.asset_id)?;
    let mode = req.gas_sponsor_mode.or(current.gas_sponsor_mode);
    let gas_rate = if req.clear_gas_rate {
        None
    } else {
        req.gas_rate.clone().or_else(|| current.gas_rate.clone())
    };
    let limits = if req.clear_limits {
        None
    } else {
        req.sponsor_limits
            .clone()
            .or_else(|| current.sponsor_limits.clone())
    };
    validate_sponsor_policy(state, gas_rate.as_deref(), limits.as_ref())?;
    let message_hex = pms_types::sponsor_policy_update_signing_message(
        &state.settings.network.network_id,
        &req.asset_id,
        mode,
        gas_rate.as_deref(),
        limits.as_ref(),
        current.sponsor_version,
    );
    Ok(ResolvedChange { current, mode, gas_rate, limits, message_hex })
}

/// `GET /v1/sponsor/policy/{asset_id}` — politique de sponsorisation courante.
/// Public : un utilisateur doit pouvoir savoir AVANT de transiger s'il devra
/// détenir du PMS, et un auditeur doit pouvoir lire les garde-fous d'un pool.
pub async fn get_sponsor_policy(
    State(state): State<AppState>,
    Path(asset_id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let meta = resolve_meta(&state, &asset_id).ok_or_else(|| ApiError::NotFound {
        kind: "asset",
        id: asset_id.clone(),
    })?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "asset_id": asset_id,
            "creator": meta.creator,
            "gas_sponsor_mode": meta.effective_sponsor_mode(),
            "gas_rate": meta.gas_rate,
            "sponsor_limits": meta.sponsor_limits,
            "sponsor_version": meta.sponsor_version,
        })),
    ))
}

/// `POST /v1/sponsor/policy/prepare` — renvoie le message canonique à SIGNER par
/// la clé du `creator`, sans rien produire. Permet la voie non-custodiale.
pub async fn sponsor_policy_prepare(
    State(state): State<AppState>,
    Json(req): Json<SponsorPolicyChangeRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let c = resolve_change(&state, &req)?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "asset_id": req.asset_id,
            "creator": c.current.creator,
            "current_sponsor_version": c.current.sponsor_version,
            "new_gas_sponsor_mode": c.mode,
            "new_gas_rate": c.gas_rate,
            "new_sponsor_limits": c.limits,
            "message_hex": c.message_hex,
        })),
    ))
}

/// `POST /v1/sponsor/policy` — applique le changement, **autorisé par la
/// signature du `creator`** (custodiale ou pré-signée). Aucun token admin requis.
/// Le consensus RE-VÉRIFIE la signature (défense en profondeur).
pub async fn sponsor_policy_update(
    State(state): State<AppState>,
    Json(req): Json<SponsorPolicyUpdateRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let c = resolve_change(&state, &req.change)?;
    let (auth_pubkey_hex, auth_signature_b64) = crate::api_fn::market::resolve_authorization(
        req.authorizer_private_key_b64.as_deref(),
        req.auth_pubkey_hex.as_deref(),
        req.auth_signature_b64.as_deref(),
        &c.message_hex,
        &c.current.creator,
        "asset creator",
    )?;

    let payload = PlainPayload::SponsorPolicyUpdate {
        asset_id: req.change.asset_id.clone(),
        gas_sponsor_mode: c.mode,
        gas_rate: c.gas_rate.clone(),
        sponsor_limits: c.limits.clone(),
        auth_pubkey_hex,
        auth_signature_b64,
    };
    let block_id = forge_persist_plain(&state, payload, "SponsorPolicyUpdate").await?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "status": "ok",
            "asset_id": req.change.asset_id,
            "gas_sponsor_mode": c.mode,
            "gas_rate": c.gas_rate,
            "sponsor_limits": c.limits,
            "block_id": block_id,
        })),
    ))
}
