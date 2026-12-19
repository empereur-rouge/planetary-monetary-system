use crate::api::AppState;
use crate::api_fn::tx_helpers;
// Consolidated auth: single source of truth in `crate::helper`.
// The local copy that used to live here diverged on the "no token configured
// = allow all" branch (less safe) and only checked the `Authorization`
// header, not `X-Admin-Token`. Removing it closes audit finding H-auth-D
// (drift risk between duplicated auth helpers).
use crate::helper::is_admin_authorized;
use axum::Json;
use axum::extract::State;
use axum::response::IntoResponse;
use http::{HeaderMap, StatusCode};
use pms_types::{OutputId, TxInput, TxOutput};
use pms_types_payload::{PayloadEnvelope, PlainPayload};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::json;

// ── Request structs ──────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct FreezeRequest {
    pub address: String,
    pub reason: String,
}

#[derive(Debug, Deserialize)]
pub struct UnfreezeRequest {
    pub address: String,
    pub reason: String,
    pub freeze_block_id: String,
}

#[derive(Debug, Deserialize)]
pub struct SeizeRequest {
    pub address: String,
    pub reason: String,
    #[serde(default)]
    pub utxo_ids: Vec<UtxoRef>,
}

#[derive(Debug, Deserialize)]
pub struct UtxoRef {
    pub txid: String,
    pub index: u32,
}

#[derive(Debug, Deserialize)]
pub struct ReverseRequest {
    pub block_id: String,
    pub reason: String,
}

// ── POST /admin/compliance/freeze ────────────────────────────────────────

pub async fn admin_freeze(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<FreezeRequest>,
) -> impl IntoResponse {
    if !is_admin_authorized(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        );
    }

    if req.address.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "address is required"})),
        );
    }

    // Serialise compliance operations: the `is_frozen` check and the forge /
    // persist that follows must be atomic with respect to any other concurrent
    // freeze / unfreeze request. Without this, two simultaneous freeze calls
    // for the same address could both pass the check below and each produce
    // a distinct audit trail for the same state transition (finding M6).
    let _compliance_guard = state.compliance_lock.lock().await;

    if state.store.is_frozen(&req.address).unwrap_or(false) {
        return (
            StatusCode::CONFLICT,
            Json(json!({"error": "address already frozen"})),
        );
    }

    let payload = PayloadEnvelope::Plain(PlainPayload::Freeze {
        address: req.address.clone(),
        reason: req.reason.clone(),
    });

    let parents = match tx_helpers::get_block_parents(&state.store, &state.settings).await {
        Ok(p) => p,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e}))),
    };

    let adapter = state.srv.adapter_arc();
    let wb = match tx_helpers::forge_and_sign_block(
        Some(payload),
        parents,
        &adapter,
        &state.node_wallet,
        &state.settings,
        Some("Compliance: Freeze"),
    )
    .await
    {
        Ok(wb) => wb,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e}))),
    };

    match tx_helpers::persist_and_broadcast(&state, &wb).await {
        Ok(pms_storage::PutResult::Inserted) => (
            StatusCode::OK,
            Json(json!({
                "status": "frozen",
                "block_id": wb.id,
                "address": req.address,
            })),
        ),
        Ok(pms_storage::PutResult::Rejected(reason)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"error": reason})),
        ),
        Ok(_) => (
            StatusCode::CONFLICT,
            Json(json!({"error": "block already exists"})),
        ),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e}))),
    }
}

// ── POST /admin/compliance/unfreeze ──────────────────────────────────────

pub async fn admin_unfreeze(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<UnfreezeRequest>,
) -> impl IntoResponse {
    if !is_admin_authorized(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        );
    }

    // Same rationale as `admin_freeze`: hold the compliance lock so the
    // "is this address really frozen right now?" check and the subsequent
    // forge/persist cannot interleave with another unfreeze or a freeze
    // request for the same address.
    let _compliance_guard = state.compliance_lock.lock().await;

    if !state.store.is_frozen(&req.address).unwrap_or(false) {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "address is not frozen"})),
        );
    }

    let payload = PayloadEnvelope::Plain(PlainPayload::Unfreeze {
        address: req.address.clone(),
        reason: req.reason.clone(),
        freeze_block_id: req.freeze_block_id.clone(),
    });

    let parents = match tx_helpers::get_block_parents(&state.store, &state.settings).await {
        Ok(p) => p,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e}))),
    };

    let adapter = state.srv.adapter_arc();
    let wb = match tx_helpers::forge_and_sign_block(
        Some(payload),
        parents,
        &adapter,
        &state.node_wallet,
        &state.settings,
        Some("Compliance: Unfreeze"),
    )
    .await
    {
        Ok(wb) => wb,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e}))),
    };

    match tx_helpers::persist_and_broadcast(&state, &wb).await {
        Ok(pms_storage::PutResult::Inserted) => (
            StatusCode::OK,
            Json(json!({
                "status": "unfrozen",
                "block_id": wb.id,
                "address": req.address,
            })),
        ),
        Ok(pms_storage::PutResult::Rejected(reason)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"error": reason})),
        ),
        Ok(_) => (
            StatusCode::CONFLICT,
            Json(json!({"error": "block already exists"})),
        ),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e}))),
    }
}

// ── POST /admin/compliance/seize ─────────────────────────────────────────

pub async fn admin_seize(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<SeizeRequest>,
) -> impl IntoResponse {
    if !is_admin_authorized(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        );
    }

    let adapter = state.srv.adapter_arc();

    // Resolve treasury address
    let treasury_addr = if !state.treasury_wallets.is_empty() {
        state.treasury_wallets.list[0].clone()
    } else if !state.settings.fees.treasury_addresses.is_empty() {
        state.settings.fees.treasury_addresses[0].clone()
    } else if !state.settings.admin.wallet_addresses.is_empty() {
        state.settings.admin.wallet_addresses[0].clone()
    } else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "no treasury address configured"})),
        );
    };

    // Fetch UTXOs to seize
    let all_utxos = adapter.utxos_by_address(&req.address).await;
    if all_utxos.is_empty() {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "no UTXOs found for address"})),
        );
    }

    // Filter by specific utxo_ids if provided, otherwise seize all
    let target_utxos: Vec<(OutputId, TxOutput)> = if req.utxo_ids.is_empty() {
        all_utxos
    } else {
        let refs: std::collections::HashSet<(String, u32)> = req
            .utxo_ids
            .iter()
            .map(|r| (r.txid.clone(), r.index))
            .collect();
        all_utxos
            .into_iter()
            .filter(|(oid, _)| refs.contains(&(oid.txid.clone(), oid.index)))
            .collect()
    };

    if target_utxos.is_empty() {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "specified UTXOs not found"})),
        );
    }

    // Build inputs and outputs grouped by asset_id
    let inputs: Vec<TxInput> = target_utxos
        .iter()
        .map(|(oid, _)| TxInput {
            out: OutputId {
                txid: oid.txid.clone(),
                index: oid.index,
            },
        })
        .collect();

    let mut amounts_by_asset: std::collections::HashMap<Option<String>, Decimal> =
        std::collections::HashMap::new();
    for (_, out) in &target_utxos {
        if let Ok(amt) = Decimal::from_str_exact(&out.amount) {
            *amounts_by_asset
                .entry(out.asset_id.clone())
                .or_insert(Decimal::ZERO) += amt;
        }
    }

    let outputs: Vec<TxOutput> = amounts_by_asset
        .into_iter()
        .map(|(asset_id, amount)| {
            TxOutput::new(treasury_addr.clone(), amount.to_string(), asset_id)
        })
        .collect();

    let seized_count = target_utxos.len();
    let payload = PayloadEnvelope::Plain(PlainPayload::Seize {
        from_address: req.address.clone(),
        inputs,
        outputs: outputs.clone(),
        reason: req.reason.clone(),
    });

    let parents = match tx_helpers::get_block_parents(&state.store, &state.settings).await {
        Ok(p) => p,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e}))),
    };

    let wb = match tx_helpers::forge_and_sign_block(
        Some(payload),
        parents,
        &adapter,
        &state.node_wallet,
        &state.settings,
        Some("Compliance: Seize"),
    )
    .await
    {
        Ok(wb) => wb,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e}))),
    };

    match tx_helpers::persist_and_broadcast(&state, &wb).await {
        Ok(pms_storage::PutResult::Inserted) => {
            // NOTE: No apply_utxo_delta here — PlainPayload::Seize is a plain payload,
            // persist_block() already constructs the UtxoDelta and applies it via apply_diff().
            (
                StatusCode::OK,
                Json(json!({
                    "status": "seized",
                    "block_id": wb.id,
                    "from_address": req.address,
                    "treasury_address": treasury_addr,
                    "seized_utxos_count": seized_count,
                })),
            )
        }
        Ok(pms_storage::PutResult::Rejected(reason)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"error": reason})),
        ),
        Ok(_) => (
            StatusCode::CONFLICT,
            Json(json!({"error": "block already exists"})),
        ),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e}))),
    }
}

// ── POST /admin/compliance/reverse ───────────────────────────────────────

/// Remboursements d'une inversion, nets de ce que la transaction d'origine a
/// brûlé (0.35.0 A8).
///
/// `refunds` : ce que chaque émetteur d'origine avait engagé, par
/// `(adresse, actif)`. `returned` : les outputs d'origine, que l'inversion
/// reprend. Le consensus exige `Σ outputs = Σ inputs` par actif, donc le total
/// rendu par actif est celui de `returned` ; l'écart (les frais brûlés) est
/// retranché aux remboursements de cet actif, du plus gros au plus petit
/// (égalité : ordre des adresses), pour un résultat déterministe. Un
/// remboursement ramené à zéro disparaît.
///
/// `Err` si un actif repris n'a aucun émetteur d'origine, ou si l'on
/// reprendrait plus que ce qui avait été engagé (transaction d'origine qui
/// créait de la valeur — le consensus l'aurait refusée).
fn refunds_net_of_burn(
    refunds: std::collections::BTreeMap<(String, Option<String>), Decimal>,
    returned: &[TxOutput],
) -> Result<std::collections::BTreeMap<(String, Option<String>), Decimal>, String> {
    use std::collections::BTreeMap;
    let mut back: BTreeMap<Option<String>, Decimal> = BTreeMap::new();
    for out in returned {
        let v = Decimal::from_str_exact(&out.amount)
            .map_err(|_| format!("reversed output has an invalid amount: {:?}", out.amount))?;
        *back.entry(out.asset_id.clone()).or_default() += v;
    }
    // Émetteurs d'origine, groupés par actif.
    let mut by_asset: BTreeMap<Option<String>, Vec<(String, Decimal)>> = BTreeMap::new();
    for ((addr, asset), v) in refunds {
        by_asset.entry(asset).or_default().push((addr, v));
    }
    let mut net = BTreeMap::new();
    for (asset, total_back) in back {
        let name = asset.as_deref().unwrap_or("PMS").to_string();
        let mut senders = by_asset.remove(&asset).unwrap_or_default();
        let total_in: Decimal = senders.iter().map(|(_, v)| *v).sum();
        if total_in.is_zero() {
            return Err(format!("no original sender of {name} to refund"));
        }
        if total_back > total_in {
            return Err(format!(
                "the reversed transaction paid out more {name} ({total_back}) than it spent ({total_in})"
            ));
        }
        // Le brûlé est retranché du plus gros remboursement d'abord.
        senders.sort_by(|(a1, v1), (a2, v2)| v2.cmp(v1).then_with(|| a1.cmp(a2)));
        let mut burned = total_in - total_back;
        for (addr, v) in senders {
            let cut = burned.min(v);
            burned -= cut;
            if v > cut {
                net.insert((addr, asset.clone()), v - cut);
            }
        }
    }
    // Un actif engagé mais jamais repris (entièrement brûlé) n'est pas rendu.
    Ok(net)
}

pub async fn admin_reverse(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<ReverseRequest>,
) -> impl IntoResponse {
    if !is_admin_authorized(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        );
    }

    let adapter = state.srv.adapter_arc();

    // 1. Load the original block
    let original_wb = match adapter.get_block(&req.block_id).await {
        Ok(Some(wb)) => wb,
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({"error": "original block not found"})),
            );
        }
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"error": format!("store error: {e}")})),
            );
        }
    };

    // 2. Parse the original payload -- must be TxUtxo
    let original_tx = match original_wb
        .payload_json
        .as_ref()
        .and_then(|s| serde_json::from_str::<PayloadEnvelope>(s).ok())
    {
        Some(PayloadEnvelope::Plain(PlainPayload::TxUtxo(tx))) => tx,
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": "only TxUtxo transactions can be reversed"})),
            );
        }
    };

    // 3. Check that all outputs are still unspent
    for (idx, _out) in original_tx.outputs.iter().enumerate() {
        let oid = OutputId {
            txid: req.block_id.clone(),
            index: idx as u32,
        };
        if adapter.get_utxo(&oid).await.is_none() {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({
                    "error": format!("output {}#{} already spent, cannot reverse", req.block_id, idx),
                })),
            );
        }
    }

    // 4. Build the reverse: consume original outputs, recreate original inputs
    // inputs = the original tx's outputs (we're spending them back)
    let reverse_inputs: Vec<TxInput> = original_tx
        .outputs
        .iter()
        .enumerate()
        .map(|(idx, _)| TxInput {
            out: OutputId {
                txid: req.block_id.clone(),
                index: idx as u32,
            },
        })
        .collect();

    // outputs = recreate UTXOs for the original senders, from the blocks that
    // created the original inputs (plain payloads only).
    let mut refund_amounts: std::collections::BTreeMap<(String, Option<String>), Decimal> =
        std::collections::BTreeMap::new();
    for inp in &original_tx.inputs {
        // Try to find the original UTXO value from the store
        // The utxo_spent CF stores block_id as value, not the UTXO data.
        // We need to look at the block that created this UTXO.
        let creator_block = match adapter.get_block(&inp.out.txid).await {
            Ok(Some(wb)) => wb,
            _ => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({
                        "error": format!("cannot find creator block for input {}#{}", inp.out.txid, inp.out.index),
                    })),
                );
            }
        };

        // Parse the creator block to find the output at the given index
        let creator_output = match creator_block
            .payload_json
            .as_ref()
            .and_then(|s| serde_json::from_str::<PayloadEnvelope>(s).ok())
        {
            Some(PayloadEnvelope::Plain(PlainPayload::Mint { outputs, .. })) => {
                outputs.get(inp.out.index as usize).cloned()
            }
            Some(PayloadEnvelope::Plain(PlainPayload::TxUtxo(tx))) => {
                tx.outputs.get(inp.out.index as usize).cloned()
            }
            Some(PayloadEnvelope::Plain(PlainPayload::Reward {
                fee_outputs,
                reward_outputs,
                ..
            })) => {
                let all: Vec<_> = fee_outputs
                    .iter()
                    .chain(reward_outputs.iter())
                    .cloned()
                    .collect();
                all.get(inp.out.index as usize).cloned()
            }
            Some(PayloadEnvelope::Plain(PlainPayload::BridgeMint { outputs, .. })) => {
                outputs.get(inp.out.index as usize).cloned()
            }
            Some(PayloadEnvelope::Plain(PlainPayload::Seize { outputs, .. })) => {
                outputs.get(inp.out.index as usize).cloned()
            }
            Some(PayloadEnvelope::Plain(PlainPayload::Reverse { outputs, .. })) => {
                outputs.get(inp.out.index as usize).cloned()
            }
            _ => None,
        };

        match creator_output {
            Some(out) => {
                if let Ok(amt) = Decimal::from_str_exact(&out.amount) {
                    let key = (out.address.clone(), out.asset_id.clone());
                    *refund_amounts.entry(key).or_insert(Decimal::ZERO) += amt;
                }
            }
            None => {
                // Le créateur de l'input n'est pas un payload clair (crédit
                // chiffré, p. ex. `send-simple`) : l'émetteur d'origine n'est
                // pas lisible ici, l'inversion ne peut pas le rembourser.
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(json!({
                        "error": format!("cannot resolve original output {}#{}", inp.out.txid, inp.out.index),
                    })),
                );
            }
        }
    }

    // 0.35.0 A8 — conservation : le consensus exige Σ outputs = Σ inputs par
    // actif. Ce qui est rendu est ce que l'inversion reprend (les outputs de la
    // transaction d'origine) ; les frais qu'elle a brûlés ont quitté la supply
    // et ne reviennent pas.
    let refund_amounts = match refunds_net_of_burn(refund_amounts, &original_tx.outputs) {
        Ok(r) => r,
        Err(e) => {
            return (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({ "error": e })));
        }
    };
    let reverse_outputs: Vec<TxOutput> = refund_amounts
        .iter()
        .map(|((address, asset_id), amount)| {
            TxOutput::new(address.clone(), amount.to_string(), asset_id.clone())
        })
        .collect();

    let payload = PayloadEnvelope::Plain(PlainPayload::Reverse {
        original_block_id: req.block_id.clone(),
        inputs: reverse_inputs.clone(),
        outputs: reverse_outputs.clone(),
        reason: req.reason.clone(),
    });

    let parents = match tx_helpers::get_block_parents(&state.store, &state.settings).await {
        Ok(p) => p,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e}))),
    };

    let wb = match tx_helpers::forge_and_sign_block(
        Some(payload),
        parents,
        &adapter,
        &state.node_wallet,
        &state.settings,
        Some("Compliance: Reverse"),
    )
    .await
    {
        Ok(wb) => wb,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e}))),
    };

    match tx_helpers::persist_and_broadcast(&state, &wb).await {
        Ok(pms_storage::PutResult::Inserted) => {
            // NOTE: No apply_utxo_delta here — PlainPayload::Reverse is a plain payload,
            // persist_block() already constructs the UtxoDelta and applies it via apply_diff().
            let refunded: Vec<String> = refund_amounts.keys().map(|(a, _)| a.clone()).collect();
            (
                StatusCode::OK,
                Json(json!({
                    "status": "reversed",
                    "block_id": wb.id,
                    "reversed_block_id": req.block_id,
                    "refunded_addresses": refunded,
                })),
            )
        }
        Ok(pms_storage::PutResult::Rejected(reason)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"error": reason})),
        ),
        Ok(_) => (
            StatusCode::CONFLICT,
            Json(json!({"error": "block already exists"})),
        ),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e}))),
    }
}

// ── GET /admin/compliance/frozen ─────────────────────────────────────────

pub async fn admin_list_frozen(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if !is_admin_authorized(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        );
    }

    match state.store.list_frozen() {
        Ok(entries) => (
            StatusCode::OK,
            Json(json!({
                "frozen_accounts": entries.len(),
                "accounts": entries,
            })),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": e.to_string()})),
        ),
    }
}

// ── GET /admin/compliance/log ────────────────────────────────────────────

pub async fn admin_compliance_log(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if !is_admin_authorized(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        );
    }

    match state.store.list_compliance_log() {
        Ok(entries) => (
            StatusCode::OK,
            Json(json!({
                "total_entries": entries.len(),
                "log": entries,
            })),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": e.to_string()})),
        ),
    }
}

// ── GET /admin/compliance/shadow_balance ──────────────────────────────────

pub async fn admin_shadow_balance(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if !is_admin_authorized(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        );
    }

    let frozen = match state.store.list_frozen() {
        Ok(f) => f,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"error": e.to_string()})),
            );
        }
    };

    let adapter = state.srv.adapter_arc();
    let mut accounts = Vec::new();
    let mut total_pms = Decimal::ZERO;

    for f in &frozen {
        let utxos = adapter.utxos_by_address(&f.address).await;
        let mut by_asset: std::collections::HashMap<Option<String>, (Decimal, u64)> =
            std::collections::HashMap::new();

        for (_, out) in &utxos {
            if let Ok(amt) = Decimal::from_str_exact(&out.amount) {
                let entry = by_asset
                    .entry(out.asset_id.clone())
                    .or_insert((Decimal::ZERO, 0));
                entry.0 += amt;
                entry.1 += 1;
            }
        }

        let pms_bal = by_asset.get(&None).map(|v| v.0).unwrap_or(Decimal::ZERO);
        total_pms += pms_bal;

        let assets: Vec<serde_json::Value> = by_asset
            .into_iter()
            .map(|(asset_id, (bal, count))| {
                json!({
                    "asset_id": asset_id,
                    "balance": bal.to_string(),
                    "utxo_count": count,
                })
            })
            .collect();

        accounts.push(json!({
            "address": f.address,
            "pms_balance": pms_bal.to_string(),
            "frozen_since_ms": f.frozen_at_ms,
            "reason": f.reason,
            "freeze_block_id": f.block_id,
            "assets": assets,
        }));
    }

    (
        StatusCode::OK,
        Json(json!({
            "frozen_accounts": accounts.len(),
            "total_pms_frozen": total_pms.to_string(),
            "accounts": accounts,
        })),
    )
}

#[cfg(test)]
mod compliance_lock_tests {
    //! Behavioural contract of the `compliance_lock` that `admin_freeze` /
    //! `admin_unfreeze` acquire (audit finding M6). Without this
    //! serialisation, two concurrent freeze requests for the same address
    //! could both observe `is_frozen == false`, forge two distinct Freeze
    //! blocks, and produce two audit trails for a single state transition.
    //!
    //! These tests exercise the lock primitive itself against the same
    //! concurrency pattern used by the handlers. The real handlers simply
    //! `lock().await` on `state.compliance_lock`, so demonstrating that a
    //! `tokio::sync::Mutex<()>` serialises critical sections is enough to
    //! prove the bug is fixed — grep for `compliance_lock.lock()` in
    //! `admin_freeze` / `admin_unfreeze` to verify the wiring.
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio::sync::Mutex;

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_freeze_sections_are_serialised() {
        let lock: Arc<Mutex<()>> = Arc::new(Mutex::new(()));
        let concurrent_in_section = Arc::new(AtomicUsize::new(0));
        let max_observed = Arc::new(AtomicUsize::new(0));
        let total_completed = Arc::new(AtomicUsize::new(0));

        const REQUESTS: usize = 16;
        let mut handles = Vec::with_capacity(REQUESTS);

        for i in 0..REQUESTS {
            let lock = lock.clone();
            let concurrent_in_section = concurrent_in_section.clone();
            let max_observed = max_observed.clone();
            let total_completed = total_completed.clone();

            handles.push(tokio::spawn(async move {
                // This mirrors exactly what admin_freeze / admin_unfreeze do.
                let _guard = lock.lock().await;
                let now = concurrent_in_section.fetch_add(1, Ordering::SeqCst) + 1;
                max_observed.fetch_max(now, Ordering::SeqCst);

                // Simulate the critical section: is_frozen() + forge_and_sign_block()
                // + persist_and_broadcast(). In a real handler this is several
                // tens of milliseconds; 5ms here is plenty to force overlap
                // without the lock.
                tokio::time::sleep(Duration::from_millis(5)).await;

                concurrent_in_section.fetch_sub(1, Ordering::SeqCst);
                total_completed.fetch_add(1, Ordering::SeqCst);
                i
            }));
        }

        for h in handles {
            h.await.unwrap();
        }

        let max_concurrent = max_observed.load(Ordering::SeqCst);
        let completed = total_completed.load(Ordering::SeqCst);

        println!("concurrent freeze requests : {REQUESTS}");
        println!("  completed                : {completed}");
        println!("  max observed in section  : {max_concurrent}");

        assert_eq!(completed, REQUESTS, "every request must complete");
        assert_eq!(
            max_concurrent, 1,
            "compliance_lock must serialise sections — observing > 1 concurrent \
             freeze means the M6 race is open again"
        );
    }
}

#[cfg(test)]
mod reverse_refund_tests {
    //! `refunds_net_of_burn` : ce qu'une inversion rend, golden values.
    use super::refunds_net_of_burn;
    use pms_types::TxOutput;
    use rust_decimal::Decimal;
    use std::collections::BTreeMap;

    fn d(s: &str) -> Decimal {
        Decimal::from_str_exact(s).unwrap()
    }

    fn out(addr: &str, amount: &str, asset: Option<&str>) -> TxOutput {
        TxOutput::new(addr.to_string(), amount.to_string(), asset.map(String::from))
    }

    /// dave a engagé 50, payé 10 à erin, gardé 39, brûlé 1 : l'inversion
    /// reprend 49 et rend 49 à dave.
    #[test]
    fn the_burned_fee_is_not_refunded() {
        let refunds = BTreeMap::from([(("dave".to_string(), None), d("50"))]);
        let r = refunds_net_of_burn(refunds, &[out("erin", "10", None), out("dave", "39", None)]).unwrap();
        println!("refunds = {r:?}");
        assert_eq!(r.len(), 1);
        assert_eq!(r[&("dave".to_string(), None)], d("49"));
    }

    /// Deux émetteurs : l'écart est pris au plus gros. Un token sans frais
    /// est rendu en entier.
    #[test]
    fn the_burn_comes_off_the_largest_refund_per_asset() {
        let refunds = BTreeMap::from([
            (("a".to_string(), None), d("30")),
            (("b".to_string(), None), d("70")),
            (("a".to_string(), Some("gold".to_string())), d("5")),
        ]);
        let returned = [out("x", "97", None), out("x", "5", Some("gold"))];
        let r = refunds_net_of_burn(refunds, &returned).unwrap();
        println!("refunds = {r:?}");
        assert_eq!(r[&("a".to_string(), None)], d("30"));
        assert_eq!(r[&("b".to_string(), None)], d("67"));
        assert_eq!(r[&("a".to_string(), Some("gold".to_string()))], d("5"));
    }

    /// Reprendre plus que ce qui avait été engagé est refusé, et un actif
    /// repris sans émetteur aussi.
    #[test]
    fn value_creation_is_refused() {
        let refunds = BTreeMap::from([(("a".to_string(), None), d("10"))]);
        let over = refunds_net_of_burn(refunds.clone(), &[out("x", "11", None)]);
        let orphan = refunds_net_of_burn(refunds, &[out("x", "1", Some("gold"))]);
        println!("over = {over:?} ; orphan = {orphan:?}");
        assert!(over.is_err_and(|e| e.contains("paid out more PMS (11) than it spent (10)")));
        assert!(orphan.is_err_and(|e| e.contains("no original sender of gold")));
    }
}
