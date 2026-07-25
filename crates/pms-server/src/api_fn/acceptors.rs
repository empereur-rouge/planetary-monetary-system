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
