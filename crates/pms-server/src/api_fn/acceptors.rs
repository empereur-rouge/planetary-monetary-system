//! Registre des accepteurs du réseau (protocole 2.10 P3).
//!
//! - `POST /admin/acceptors` — inscrit / retire des accepteurs. Forge un bloc
//!   `AcceptorUpdate` signé Coordinator (l'autorité est re-vérifiée au consensus
//!   par `validate_payload_authority`).
//! - `GET /v1/acceptors` — **public**. La composition du réseau est précisément
//!   ce qu'un utilisateur, un partenaire ou un régulateur doit pouvoir vérifier
//!   sans demander la permission : c'est elle qui rend l'engagement « réseau
//!   limité » opposable. La cacher la viderait de sa valeur probante.

use crate::api::AppState;
use crate::api_error::ApiError;
use crate::api_fn::market::forge_persist_plain;
use axum::Json;
use axum::extract::State;
use axum::response::IntoResponse;
use pms_types::PlainPayload;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Corps de `POST /admin/acceptors`.
#[derive(Debug, Deserialize)]
pub struct AcceptorUpdateRequest {
    /// Adresses à inscrire (bech32m, pubkey hex compressée ou non).
    #[serde(default)]
    pub add: Vec<String>,
    /// Adresses à retirer, mêmes formes acceptées.
    #[serde(default)]
    pub remove: Vec<String>,
}

/// Réponse de `POST /admin/acceptors`.
#[derive(Debug, Serialize)]
pub struct AcceptorUpdateResponse {
    pub block_id: String,
    pub added: usize,
    pub removed: usize,
}

/// `POST /admin/acceptors` — met à jour le registre.
///
/// Refuse une requête vide : forger un bloc DAG qui n'exprime aucun changement
/// polluerait l'historique d'audit — or c'est cet historique qui prouve la
/// composition du réseau à une date donnée.
pub async fn admin_update_acceptors(
    State(state): State<AppState>,
    Json(req): Json<AcceptorUpdateRequest>,
) -> Result<impl IntoResponse, ApiError> {
    if req.add.is_empty() && req.remove.is_empty() {
        return Err(ApiError::InvalidField {
            field: "add/remove",
            reason: "at least one address to add or remove".into(),
        });
    }
    for addr in req.add.iter().chain(req.remove.iter()) {
        crate::api_fn::recipient::validate_recipient_address(addr)?;
    }

    let (added, removed) = (req.add.len(), req.remove.len());
    let payload = PlainPayload::AcceptorUpdate {
        add: req.add,
        remove: req.remove,
        authorization: None,
    };
    let block_id = forge_persist_plain(&state, payload, "AcceptorUpdate").await?;

    Ok(Json(AcceptorUpdateResponse {
        block_id,
        added,
        removed,
    }))
}

/// `GET /v1/acceptors` — liste publique des accepteurs inscrits.
pub async fn list_acceptors(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    use pms_storage::AcceptorStorage;
    let acceptors = state
        .store
        .list_acceptors()
        .map_err(|e| ApiError::StorageError {
            reason: format!("list acceptors: {e}"),
        })?;
    Ok(Json(json!({
        "count": acceptors.len(),
        "acceptors": acceptors,
        // Sans le mode, un client ne peut pas savoir si la liste CONTRAINT
        // quoi que ce soit : le registre existe même quand la boucle est ouverte.
        "restricted_mode": state.is_restricted(),
    })))
}

// ═══════════════════════════════════════════════════════════════════════════
// Politique de transfert par actif (protocole 2.10 P4)
// ═══════════════════════════════════════════════════════════════════════════

/// Corps de `POST /v1/asset/transfer-policy/prepare`.
#[derive(Debug, Deserialize)]
pub struct TransferPolicyPrepareRequest {
    /// Asset ciblé : `asset_id` d'un token OU `"collection:class"` d'une classe SFT.
    pub asset_id: String,
}

/// `POST /v1/asset/transfer-policy/prepare` — renvoie le message canonique que
/// le `creator` doit signer pour graver la politique restreinte.
///
/// Voie **non-custodiale** : le créateur signe hors serveur, le coordinateur ne
/// voit jamais sa clé. C'est la seule voie offerte — graver la nature d'un actif
/// de façon irréversible ne doit pas pouvoir se faire en confiant une clé.
pub async fn transfer_policy_prepare(
    State(state): State<AppState>,
    Json(req): Json<TransferPolicyPrepareRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let meta =
        crate::api_fn::market::resolve_meta(&state, &req.asset_id).ok_or(ApiError::NotFound {
            kind: "asset",
            id: req.asset_id.clone(),
        })?;
    if meta.transfer_policy.is_acceptors_only() {
        return Err(ApiError::Conflict(format!(
            "asset {} is already engraved AcceptorsOnly (irreversible)",
            req.asset_id
        )));
    }
    let message_hex = pms_types::asset_transfer_policy_signing_message(
        &state.settings.network.network_id,
        &req.asset_id,
    );
    Ok(Json(json!({
        "asset_id": req.asset_id,
        "creator": meta.creator,
        "target_policy": "AcceptorsOnly",
        "message_hex": message_hex,
        "irreversible": true,
    })))
}

/// Corps de `POST /v1/asset/transfer-policy`.
#[derive(Debug, Deserialize)]
pub struct TransferPolicySetRequest {
    pub asset_id: String,
    /// Clé publique secp256k1 (hex sec1) du `creator`.
    pub auth_pubkey_hex: String,
    /// Signature ECDSA (base64 DER) du `creator` sur `message_hex`.
    pub auth_signature_b64: String,
}

/// `POST /v1/asset/transfer-policy` — **grave** la politique restreinte.
///
/// Opération à sens unique : aucun endpoint ne revient à `Open`. Le consensus
/// re-vérifie la signature ET refuse un actif déjà gravé (défense en profondeur).
pub async fn set_transfer_policy(
    State(state): State<AppState>,
    Json(req): Json<TransferPolicySetRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let payload = PlainPayload::AssetTransferPolicySet {
        asset_id: req.asset_id.clone(),
        auth_pubkey_hex: req.auth_pubkey_hex,
        auth_signature_b64: req.auth_signature_b64,
    };
    let block_id = forge_persist_plain(&state, payload, "AssetTransferPolicySet").await?;
    Ok(Json(json!({
        "status": "engraved",
        "asset_id": req.asset_id,
        "transfer_policy": "AcceptorsOnly",
        "irreversible": true,
        "block_id": block_id,
    })))
}
