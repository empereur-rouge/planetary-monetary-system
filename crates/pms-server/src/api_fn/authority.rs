//! Cold-authority approval requests (0.37.0 B4e, `docs/KEY_CUSTODY.md` §5.4).
//!
//! Once a ledger has an approver set, a privileged act forged without
//! approvals is refused by the consensus (`cold authority: approval required`).
//! The privileged route then answers `409 / 3078` with a `request_id`:
//!
//! 1. `block_refusal_error` (called where the admin forging paths map a
//!    consensus refusal) opens an [`AuthorityRequest`] for the refused payload:
//!    what is approved, on which network and ledger, by which sets — kept
//!    [`REQUEST_TTL_MS`] in RAM for `GET`. The bridge does the same with the
//!    `BridgeMint` its destination refused.
//! 2. `GET /admin/authority/requests/{id}` serves that document. Each approver
//!    runs `tools-cli authority-approve <request.json> <key>` offline: the
//!    tool recomputes the message from the subject, shows the act and adds its
//!    signature to the file.
//! 3. `POST /admin/authority/submit` with the completed document forges the
//!    act with its approvals; the consensus verifies them.
//!
//! The submission is **self-contained**: it rebuilds the act from the
//! document's subject, so an engine restart between the request and the
//! submission loses nothing (the RAM cache only serves the `GET`). A governance
//! proposal is announced at submission time (`announced_at_ms = max(now,
//! not_before_ms)`), so its timelock runs from the approved announcement.

use crate::api::AppState;
use crate::api_error::ApiError;
use axum::Json;
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use pms_core::validations::cold_authority::{APPROVAL_REQUIRED, COLD_AUTHORITY, required_sets};
use pms_storage::ConfigStorage;
use pms_types::{ApprovedAct, AuthorityRequest, OwnershipTransferData, PayloadEnvelope, PlainPayload};
use serde_json::json;
use std::num::NonZeroUsize;

/// How long an open request stays readable by `GET` (7 days).
pub const REQUEST_TTL_MS: u64 = 7 * 24 * 3600 * 1000;

/// Most requests kept at once (the oldest is dropped beyond).
pub const MAX_OPEN_REQUESTS: usize = 256;

/// The open requests of this engine, every ledger together (shared by every
/// clone of [`AppState`]). Read with `peek`, so the oldest opened is the one
/// dropped beyond [`MAX_OPEN_REQUESTS`].
pub struct AuthorityRequests {
    open: parking_lot::Mutex<lru::LruCache<String, (AuthorityRequest, u64)>>,
}

impl Default for AuthorityRequests {
    fn default() -> Self {
        let cap = NonZeroUsize::new(MAX_OPEN_REQUESTS).expect("MAX_OPEN_REQUESTS > 0");
        Self {
            open: parking_lot::Mutex::new(lru::LruCache::new(cap)),
        }
    }
}

fn live(opened_ms: u64, now_ms: u64) -> bool {
    now_ms.saturating_sub(opened_ms) < REQUEST_TTL_MS
}

impl AuthorityRequests {
    fn insert(&self, request: AuthorityRequest, now_ms: u64) {
        self.open
            .lock()
            .put(request.request_id.clone(), (request, now_ms));
    }

    fn get(&self, request_id: &str, now_ms: u64) -> Option<(AuthorityRequest, u64)> {
        self.open
            .lock()
            .peek(&request_id.to_ascii_lowercase())
            .filter(|(_, opened)| live(*opened, now_ms))
            .cloned()
    }

    fn list(&self, now_ms: u64) -> Vec<(AuthorityRequest, u64)> {
        let mut v: Vec<_> = self
            .open
            .lock()
            .iter()
            .map(|(_, entry)| entry)
            .filter(|(_, opened)| live(*opened, now_ms))
            .cloned()
            .collect();
        v.sort_by_key(|(_, opened)| *opened);
        v
    }

    fn remove(&self, request_id: &str) {
        self.open.lock().pop(&request_id.to_ascii_lowercase());
    }
}

/// The network id the consensus of `state`'s ledger verifies approvals with
/// (the adapter's wire meta, as `persist` reads it).
fn network_id(state: &AppState) -> String {
    state
        .srv
        .adapter_arc()
        .wire_meta()
        .map(|m| m.network_id)
        .unwrap_or_else(|| state.settings.network.network_id.clone())
}

/// Opens a request for `payload` on `state`'s ledger (fresh `request_id`,
/// `not_before_ms = now`, the sets the ledger's governed config requires) and
/// returns its id.
pub(crate) fn open_request(state: &AppState, payload: &PlainPayload) -> Result<String, ApiError> {
    let cfg = state
        .store
        .get_runtime_config()
        .map_err(|e| ApiError::Internal {
            reason: format!("runtime config: {e}"),
        })?;
    let now = pms_utils::ts_ms();
    let request = AuthorityRequest::for_payload(
        payload,
        &network_id(state),
        &state.ledger_id,
        now,
        required_sets(payload, &cfg),
    )
    .ok_or_else(|| ApiError::Internal {
        reason: "payload cannot carry approvals".into(),
    })?;
    let id = request.request_id.clone();
    tracing::info!(
        request_id = %id,
        kind = %request.kind,
        ledger = %request.ledger_id,
        "cold authority: approval request opened"
    );
    state.authority_requests.insert(request, now);
    Ok(id)
}

/// The `ApiError` of a cold-authority refusal on an admin forging path:
/// `3078` with a freshly opened request when `payload` only lacks its
/// approvals, `3079` for approvals the consensus refused. `None` for any other
/// refusal (the caller keeps its own mapping). `payload` is only produced when
/// a request is to be opened.
pub(crate) fn refusal_error(
    state: &AppState,
    reason: &str,
    payload: impl FnOnce() -> Option<PlainPayload>,
) -> Option<ApiError> {
    if !reason.starts_with(COLD_AUTHORITY) {
        return None;
    }
    if reason.starts_with(APPROVAL_REQUIRED) {
        match payload().map(|p| open_request(state, &p)) {
            Some(Ok(request_id)) => {
                return Some(ApiError::AuthorityApprovalRequired {
                    request_id,
                    reason: reason.to_string(),
                });
            }
            Some(Err(e)) => tracing::error!("cold authority: could not open an approval request: {e:?}"),
            None => tracing::error!("cold authority: refused block carries no plain payload"),
        }
    }
    Some(ApiError::AuthorityRejected {
        reason: reason.to_string(),
    })
}

/// [`refusal_error`] for the refusal of block `wb`.
pub(crate) fn block_refusal_error(
    state: &AppState,
    wb: &pms_wire::WireBlock,
    reason: &str,
) -> Option<ApiError> {
    refusal_error(state, reason, || {
        match serde_json::from_str::<PayloadEnvelope>(wb.payload_json.as_deref()?).ok()? {
            PayloadEnvelope::Plain(p) => Some(p),
            _ => None,
        }
    })
}

/// `GET /admin/authority/requests` — the open requests (newest last).
pub async fn admin_list_authority_requests(State(state): State<AppState>) -> impl IntoResponse {
    let now = pms_utils::ts_ms();
    let requests: Vec<_> = state
        .authority_requests
        .list(now)
        .into_iter()
        .map(|(r, opened)| {
            json!({
                "request_id": r.request_id,
                "kind": r.kind,
                "ledger_id": r.ledger_id,
                "required": r.required,
                "opened_at_ms": opened,
                "expires_at_ms": opened.saturating_add(REQUEST_TTL_MS),
            })
        })
        .collect();
    Json(json!({ "count": requests.len(), "requests": requests }))
}

/// `GET /admin/authority/requests/{id}` — the document to approve, plus the
/// message it yields (informative: `tools-cli authority-approve` recomputes it).
pub async fn admin_get_authority_request(
    State(state): State<AppState>,
    Path(request_id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let (request, opened) = state
        .authority_requests
        .get(&request_id, pms_utils::ts_ms())
        .ok_or(ApiError::NotFound {
            kind: "authority request",
            id: request_id,
        })?;
    let mut doc = serde_json::to_value(&request).map_err(|e| ApiError::Internal {
        reason: format!("serialize request: {e}"),
    })?;
    doc["message"] = json!(request.message());
    doc["expires_at_ms"] = json!(opened.saturating_add(REQUEST_TTL_MS));
    Ok(Json(doc))
}

/// `POST /admin/authority/submit` — forges the approved act of a completed
/// [`AuthorityRequest`] on its ledger. `200` with the block id; `3079` when the
/// consensus refuses the approvals (quorum, foreign key, bad signature, reused
/// request); `2xxx` for a malformed document.
pub async fn admin_submit_authority_request(
    State(state): State<AppState>,
    Json(request): Json<AuthorityRequest>,
) -> Response {
    let reply = match submit(&state, &request).await {
        Ok(reply) => reply,
        Err(e) => return e.into_response(),
    };
    if reply.status().is_success() {
        state.authority_requests.remove(&request.request_id);
        tracing::info!(
            request_id = %request.request_id,
            kind = %request.kind,
            ledger = %request.ledger_id,
            "cold authority: approved act persisted"
        );
    }
    reply
}

async fn submit(state: &AppState, request: &AuthorityRequest) -> Result<Response, ApiError> {
    let target = state.ledger_state(&request.ledger_id)?;
    let expected_network = network_id(&target);
    if request.network_id != expected_network {
        return Err(ApiError::InvalidField {
            field: "network_id",
            reason: format!(
                "request is for network {}, this ledger runs {expected_network}",
                request.network_id
            ),
        });
    }
    if request.approvals.is_empty() {
        return Err(ApiError::InvalidField {
            field: "approvals",
            reason: "no approval yet: run `tools-cli authority-approve` on the file".into(),
        });
    }
    let act = request.act().map_err(|reason| ApiError::InvalidField {
        field: "subject",
        reason,
    })?;
    let authorization = request.authorization();
    let mut out = json!({
        "request_id": request.request_id,
        "kind": request.kind,
        "ledger_id": request.ledger_id,
        "approvals": request.approvals.len(),
    });
    match act {
        ApprovedAct::Proposal(decision) => {
            let cfg = target
                .store
                .get_runtime_config()
                .map_err(|e| ApiError::Internal {
                    reason: format!("runtime config: {e}"),
                })?;
            crate::api_fn::governance::check_proposal(&cfg, &decision.update, decision.tier)?;
            let announced_at_ms = pms_utils::ts_ms().max(request.not_before_ms);
            let proposed = crate::api_fn::governance::propose_at(
                &target,
                &cfg,
                decision.update,
                decision.tier,
                decision.reason,
                announced_at_ms,
                Some(authorization),
            )
            .await?;
            out["block_id"] = json!(proposed.block_id);
            out["proposal_id"] = json!(proposed.proposal_id);
            out["announced_at_ms"] = json!(proposed.announced_at_ms);
            out["enact_after_ms"] = json!(proposed.enact_after_ms);
            out["instant"] = json!(proposed.instant);
        }
        ApprovedAct::Payload(mint @ PlainPayload::BridgeMint { .. }) => {
            // Forged by the bridge engine, which re-reads the lock and marks
            // its status index — the bridge's own reply (201 like a retry).
            return crate::api_fn::bridge::submit_approved_mint(
                state,
                &request.ledger_id,
                &mint,
                authorization,
            )
            .await;
        }
        ApprovedAct::Payload(PlainPayload::LedgerOwnershipTransfer {
            ledger_id: transferred,
            encrypted_transfer,
            ..
        }) => {
            // Recorded on `main`, under `main`'s set, like the route does (the
            // consensus of any other ledger refuses it as well).
            if target.ledger_id != pms_config::MAIN_LEDGER_ID {
                return Err(ApiError::InvalidField {
                    field: "ledger_id",
                    reason: "a ledger ownership transfer is recorded on the main ledger only".into(),
                });
            }
            // The new owner is applied from the approved block itself: the
            // Coordinator is one of its recipients.
            let data: OwnershipTransferData = encrypted_transfer
                .decrypt_with(target.node_wallet.x25519_secret_hex().as_str())
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .ok_or(ApiError::InvalidField {
                    field: "subject",
                    reason: "the transfer data does not decrypt with this Coordinator's key".into(),
                })?;
            if data.new_owner_pubkey.is_some() != data.new_owner_x25519_pubkey.is_some() {
                return Err(ApiError::InvalidField {
                    field: "subject",
                    reason: "the transfer names no owner X25519 key (request made before 0.37.0): \
                             open a new one"
                        .into(),
                });
            }
            if target.ledger_mgr.as_ref().and_then(|m| m.get(&transferred)).is_none() {
                return Err(ApiError::NotFound {
                    kind: "ledger",
                    id: transferred,
                });
            }
            let block_id = forge(&target, request).await?;
            crate::api_fn::ledger::apply_ownership_transfer(
                &target,
                &transferred,
                data.new_owner_pubkey.clone(),
                data.new_owner_x25519_pubkey,
            )
            .map_err(|e| ApiError::Internal {
                reason: format!("state update failed (block {block_id} persisted): {e}"),
            })?;
            out["block_id"] = json!(block_id);
            out["ledger"] = json!(transferred);
            out["new_owner"] = json!(data.new_owner_pubkey);
        }
        ApprovedAct::Payload(_) => {
            out["block_id"] = json!(forge(&target, request).await?);
        }
    }
    Ok(Json(out).into_response())
}

/// Forges the approved payload of `request` (approvals embedded) on `target`.
async fn forge(target: &AppState, request: &AuthorityRequest) -> Result<String, ApiError> {
    let payload = request
        .approved_payload()
        .map_err(|reason| ApiError::InvalidField {
            field: "subject",
            reason,
        })?;
    crate::api_fn::market::forge_persist_plain(target, payload, &request.kind).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(id: &str) -> AuthorityRequest {
        AuthorityRequest {
            request_id: id.into(),
            network_id: "n".into(),
            ledger_id: "main".into(),
            kind: "Seize".into(),
            subject: json!({}),
            not_before_ms: 0,
            required: vec![],
            approvals: vec![],
        }
    }

    #[test]
    fn requests_expire_and_the_oldest_goes_when_full() {
        let c = AuthorityRequests::default();
        c.insert(request("aa"), 1_000);
        assert!(c.get("AA", 1_000 + REQUEST_TTL_MS - 1).is_some(), "id is case-insensitive");
        assert!(c.get("aa", 1_000 + REQUEST_TTL_MS).is_none(), "expired");
        for i in 0..MAX_OPEN_REQUESTS + 1 {
            c.insert(request(&format!("{i:032x}")), 10_000 + i as u64);
        }
        let open = c.list(20_000);
        println!(
            "open after {} inserts: {} (first {}, last {})",
            MAX_OPEN_REQUESTS + 1,
            open.len(),
            open[0].0.request_id,
            open[open.len() - 1].0.request_id
        );
        assert_eq!(open.len(), MAX_OPEN_REQUESTS);
        assert_eq!(open[0].0.request_id, format!("{:032x}", 1), "oldest dropped");
        c.remove(&format!("{:032x}", 5));
        assert_eq!(c.list(20_000).len(), MAX_OPEN_REQUESTS - 1);
    }

    #[test]
    fn the_ttl_is_exclusive() {
        assert!(live(0, REQUEST_TTL_MS - 1));
        assert!(!live(0, REQUEST_TTL_MS));
    }
}
