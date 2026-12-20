use crate::api::AppState;
use crate::helper::is_admin_authorized;
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use pms_bridge::engine::BridgeEngine;
use pms_bridge::store::BridgeStore;
use pms_bridge::types::{BridgeDisableRequest, BridgeEnableRequest, BridgeTransferRequest};
use pms_bridge::{RetryOutcome, TransferOutcome};
use crate::api_error::ApiError;
use pms_storage::ConfigStorage;
use pms_types::PlainPayload;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::json;

/// Fenêtre de fraîcheur (±5 min) d'une preuve de contrôle de `from_address`.
const BRIDGE_PROOF_FRESHNESS_MS: i64 = 300_000;

/// Message canonique signé par le PROPRIÉTAIRE de `from_address` pour prouver le
/// contrôle des fonds lors d'un transfert bridge non-admin. Lie réseau + les deux
/// ledgers + from/to + montant + asset + ts — une signature ne peut ni être
/// détournée vers d'autres champs ni rejouée sur un autre réseau. SHA-256
/// domain-separated, rendu en hex (comme les autres messages signés du projet).
pub fn bridge_transfer_signing_message(
    network_id: &str,
    from_ledger: &str,
    to_ledger: &str,
    from_address: &str,
    to_address: &str,
    amount: &str,
    asset_id: Option<&str>,
    ts_ms: i64,
) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(b"PMS_BRIDGE_TRANSFER_v1|");
    for field in [
        network_id,
        from_ledger,
        to_ledger,
        from_address,
        to_address,
        amount,
        asset_id.unwrap_or(""),
    ] {
        h.update(field.as_bytes());
        h.update(b"|");
    }
    h.update(ts_ms.to_le_bytes());
    hex::encode(h.finalize())
}

/// Vérifie qu'un appelant NON-admin prouve le **contrôle de `req.from_address`**
/// avant qu'`execute_transfer` ne détruise ses UTXOs : `from_pubkey_hex` doit (a)
/// dériver vers `from_address` (bon propriétaire), (b) avoir signé le message
/// canonique du transfert, (c) dans la fenêtre de fraîcheur. Une future route
/// bridge non-custodiale passe le résultat comme `authorized` à `execute_transfer`.
/// Diff i128 pour qu'un `ts_ms` malicieux ne fasse pas déborder.
pub fn from_address_control_proven(
    network_id: &str,
    req: &BridgeTransferRequest,
    from_pubkey_hex: &str,
    signature_b64: &str,
    ts_ms: i64,
) -> bool {
    let now = pms_utils::ts_ms() as i128;
    if (now - ts_ms as i128).abs() > BRIDGE_PROOF_FRESHNESS_MS as i128 {
        return false;
    }
    // La clé doit dériver vers from_address (preuve que c'est bien le propriétaire).
    if !pms_core::validations::ownership::unlock_matches_address(from_pubkey_hex, &req.from_address)
    {
        return false;
    }
    let msg = bridge_transfer_signing_message(
        network_id,
        &req.from_ledger,
        &req.to_ledger,
        &req.from_address,
        &req.to_address,
        &req.amount,
        req.asset_id.as_deref(),
        ts_ms,
    );
    pms_core::validations::signature::verify_detached_signature(
        msg.as_bytes(),
        from_pubkey_hex,
        signature_b64,
    )
    .is_ok()
}

/// Validates a raw `cross_ledger_fee_multiplier` config value and converts
/// it to a `Decimal` suitable for fee arithmetic.
///
/// Returns:
/// * `Ok(Some(dec))` — multiplier is a finite positive value that fits in `Decimal`.
/// * `Ok(None)` — multiplier is exactly `0.0`, the operator-intended way to
///   disable the cross-ledger surcharge entirely.
/// * `Err(reason)` — multiplier is NaN, ±Inf, negative, or too large to
///   represent as `Decimal`. The caller must surface this loudly and
///   skip the fee rather than silently default to something like `2×`.
fn validate_cross_ledger_multiplier(multiplier: f64) -> Result<Option<Decimal>, &'static str> {
    if multiplier.is_nan() {
        return Err("value is NaN");
    }
    if !multiplier.is_finite() {
        return Err("value is infinite");
    }
    if multiplier < 0.0 {
        return Err("value is negative");
    }
    if multiplier == 0.0 {
        return Ok(None);
    }
    match Decimal::from_f64_retain(multiplier) {
        Some(dec) => Ok(Some(dec)),
        None => Err("value cannot be represented as Decimal"),
    }
}

/// Helper: construit un BridgeEngine depuis l'AppState.
fn bridge_engine(state: &AppState) -> Option<BridgeEngine> {
    let mgr = state.ledger_mgr.as_ref()?;
    let default = mgr.default_ledger()?;
    let bridge_store = BridgeStore::new(default.store.clone());
    Some(BridgeEngine::new(
        mgr.clone(),
        bridge_store,
        state.node_wallet.clone(),
    ))
}

/// POST /admin/bridge/enable — Active un pont (admin, n'importe quels ledgers)
pub async fn admin_bridge_enable(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<BridgeEnableRequest>,
) -> impl IntoResponse {
    if !is_admin_authorized(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }

    let Some(engine) = bridge_engine(&state) else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "multi-ledger not enabled"})),
        )
            .into_response();
    };

    match engine.enable_bridge(&req, true, None) {
        Ok(link) => (StatusCode::CREATED, Json(json!(link))).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": e.to_string()})),
        )
            .into_response(),
    }
}

/// POST /admin/bridge/disable — Coupe un pont (admin)
pub async fn admin_bridge_disable(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<BridgeDisableRequest>,
) -> impl IntoResponse {
    if !is_admin_authorized(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }

    let Some(engine) = bridge_engine(&state) else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "multi-ledger not enabled"})),
        )
            .into_response();
    };

    match engine.disable_bridge(&req, true, None) {
        Ok(link) => (StatusCode::OK, Json(json!(link))).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": e.to_string()})),
        )
            .into_response(),
    }
}

/// POST /admin/bridge/transfer — Transfert cross-ledger (admin)
pub async fn admin_bridge_transfer(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<BridgeTransferRequest>,
) -> impl IntoResponse {
    if !is_admin_authorized(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }

    let engine = match bridge_gates(&state, req.asset_id.is_none()) {
        Ok(engine) => engine,
        Err(resp) => return resp,
    };

    // Frais cross-ledger (base_fee × cross_ledger_multiplier), coté AVANT le
    // transfert : il est BRÛLÉ dans le `BridgeLock` (sélection de coins de
    // `amount + fee`, 0.35.0 A8), puis crédité au pool de frais du ledger
    // source, comme un frais de transfert. Un lock ne dépense qu'un actif :
    // un bridge de token ne paie pas de frais en PMS (avant A8, un frais était
    // crédité au pool sans que personne ne l'ait payé).
    let fee = cross_ledger_fee(&state, &req);

    // `authorized = true`: the admin token was verified above. This is the
    // operator (seize-like) path. A future non-admin bridge route must instead
    // pass `from_address_control_proven(...)` (proof-of-possession signature).
    // Le lock est inscrit dans les deux issues `Ok` : son frais est brûlé.
    match engine.execute_transfer(&req, true, fee).await {
        Ok(TransferOutcome::Minted(resp)) => {
            credit_burned_fee(&state, &req.from_ledger, fee).await;
            (StatusCode::CREATED, Json(json!(resp))).into_response()
        }
        Ok(TransferOutcome::MintPending {
            lock_block_id,
            reason,
            refused,
        }) => {
            credit_burned_fee(&state, &req.from_ledger, fee).await;
            mint_pending_reply(&state, &lock_block_id, reason, refused)
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": e.to_string()})),
        )
            .into_response(),
    }
}

/// Frais cross-ledger d'un transfert de PMS natif : la même cotation qu'un
/// transfert (assiette native), multipliée par
/// `[fees].cross_ledger_fee_multiplier`. Un multiplicateur invalide (NaN,
/// infini, négatif, non représentable) ne fait payer AUCUN frais et le dit
/// fort : une config invalide ne doit jamais facturer un montant mystère.
fn cross_ledger_fee(state: &AppState, req: &BridgeTransferRequest) -> Decimal {
    // Un lock ne dépense qu'un actif : un bridge de token ne peut pas brûler
    // de PMS, il ne paie donc pas de frais.
    if req.asset_id.is_some() {
        return Decimal::ZERO;
    }
    let multiplier_f64 = state.settings.fees.cross_ledger_fee_multiplier;
    match validate_cross_ledger_multiplier(multiplier_f64) {
        Ok(Some(multiplier_dec)) => {
            let base_fee = crate::api_fn::tx_helpers::quote_transfer_fee(
                &state.store,
                &state.tps_tracker,
                req.asset_id.as_deref(),
                Decimal::from_str_exact(&req.amount).unwrap_or(Decimal::ZERO),
            );
            base_fee
                .checked_mul(multiplier_dec)
                .map(|m| m.round_dp(8))
                .unwrap_or(Decimal::ZERO)
        }
        // multiplier == 0.0 → operator explicitly disabled the surcharge.
        Ok(None) => Decimal::ZERO,
        Err(reason) => {
            tracing::error!(
                target = "pms_bridge",
                multiplier = multiplier_f64,
                from_ledger = %req.from_ledger,
                to_ledger = %req.to_ledger,
                %reason,
                "Invalid cross_ledger_fee_multiplier — cross-ledger fee NOT charged. \
                 Fix [fees].cross_ledger_fee_multiplier in the config."
            );
            Decimal::ZERO
        }
    }
}

/// Crédite au pool de frais du ledger `ledger` un frais que le `BridgeLock`
/// de ce ledger vient de brûler (le recyclage rend ce qui a été détruit, là où
/// il l'a été).
async fn credit_burned_fee(state: &AppState, ledger: &str, fee: Decimal) {
    if fee <= Decimal::ZERO {
        return;
    }
    let instance = state.ledger_mgr.as_ref().and_then(|m| m.get(ledger));
    match instance {
        Some(inst) if ledger != pms_config::MAIN_LEDGER_ID => {
            crate::api_fn::tx_helpers::accumulate_tx_fee(&state.for_ledger(&inst), fee).await
        }
        _ => crate::api_fn::tx_helpers::accumulate_tx_fee(state, fee).await,
    }
    tracing::info!(target = "pms_bridge", %fee, ledger, "cross-ledger fee burned in the lock and pooled");
}

/// Corps de `POST /admin/bridge/retry`.
#[derive(Debug, Deserialize)]
pub struct BridgeRetryRequest {
    /// Ledger où le `BridgeLock` a été persisté.
    pub from_ledger: String,
    /// Le lock dont le mint est en attente (cf. code `3076`).
    pub lock_block_id: String,
}

/// POST /admin/bridge/retry — livre le `BridgeMint` d'un lock dont le mint a
/// échoué (code `3076`). Tout est relu dans le lock ; la destination refuse un
/// second mint du même lock. Mêmes gardes que le transfert (mode restreint,
/// kill-switch d'émission pour le PMS natif). `201` comme un transfert ;
/// `404/3040` lock inconnu, `409/3050` déjà livré, `503/3076` mint encore
/// refusé.
pub async fn admin_bridge_retry(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<BridgeRetryRequest>,
) -> impl IntoResponse {
    if !is_admin_authorized(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    // L'actif n'est connu qu'en relisant le lock : le kill-switch natif est
    // passé à l'engine, qui le juge avant de forger.
    let engine = match bridge_gates(&state, false) {
        Ok(engine) => engine,
        Err(resp) => return resp,
    };
    retry_reply(&state, &engine, &req.from_ledger, &req.lock_block_id, None).await
}

/// Relance le mint du lock `lock_block_id` de `from_ledger`, avec les
/// approbations de l'autorité froide de la destination s'il y en a (0.37.0
/// B4e), et la réponse HTTP de la relance. Les gardes du bridge sont passées.
async fn retry_reply(
    state: &AppState,
    engine: &BridgeEngine,
    from_ledger: &str,
    lock_block_id: &str,
    authorization: Option<pms_types::AuthorityAuthorization>,
) -> axum::response::Response {
    let native_allowed = native_mint_enabled(state);
    match engine
        .retry_mint(from_ledger, lock_block_id, native_allowed, authorization)
        .await
    {
        Ok(RetryOutcome::Minted(resp)) => (StatusCode::CREATED, Json(json!(resp))).into_response(),
        Ok(RetryOutcome::NativeMintDisabled) => native_mint_disabled(),
        Ok(RetryOutcome::AlreadyMinted) => ApiError::AlreadyExists {
            kind: "bridge mint",
            id: lock_block_id.to_string(),
        }
        .into_response(),
        Ok(RetryOutcome::NotALock) => ApiError::NotFound {
            kind: "bridge lock",
            id: lock_block_id.to_string(),
        }
        .into_response(),
        Ok(RetryOutcome::MintPending { reason, refused }) => {
            mint_pending_reply(state, lock_block_id, reason, refused)
        }
        Err(e) => ApiError::Internal {
            reason: format!("bridge retry: {e:#}"),
        }
        .into_response(),
    }
}

/// `3076` (mint en attente, à relancer), ou `3078` avec une demande
/// d'approbation quand la destination a refusé ce mint faute des approbations
/// de son autorité froide (0.37.0 B4e) : `POST /admin/authority/submit` le
/// livrera.
fn mint_pending_reply(
    state: &AppState,
    lock_block_id: &str,
    reason: String,
    refused: Option<pms_bridge::RefusedMint>,
) -> axum::response::Response {
    use pms_core::validations::cold_authority::APPROVAL_REQUIRED;
    if let Some(mint) = refused.filter(|m| m.reason.starts_with(APPROVAL_REQUIRED)) {
        let opened = state
            .ledger_state(&mint.dest_ledger_id)
            .and_then(|dest| crate::api_fn::authority::open_request(&dest, &mint.payload));
        match opened {
            Ok(request_id) => {
                return ApiError::AuthorityApprovalRequired {
                    request_id,
                    reason: format!("{} (BridgeMint of lock {lock_block_id})", mint.reason),
                }
                .into_response();
            }
            Err(e) => tracing::error!(
                target = "pms_bridge",
                lock_block_id,
                "cold authority: could not open an approval request for the mint: {e:?}"
            ),
        }
    }
    ApiError::BridgeMintPending {
        lock_block_id: lock_block_id.to_string(),
        reason,
    }
    .into_response()
}

/// Livre un `BridgeMint` approuvé (`POST /admin/authority/submit`) : le
/// sujet doit être exactement le mint que le lock donne aujourd'hui, vers
/// `dest_ledger`. Mêmes gardes que la relance.
pub(crate) async fn submit_approved_mint(
    state: &AppState,
    dest_ledger: &str,
    mint: &PlainPayload,
    authorization: pms_types::AuthorityAuthorization,
) -> Result<axum::response::Response, ApiError> {
    let PlainPayload::BridgeMint {
        source_ledger_id,
        lock_block_id,
        ..
    } = mint
    else {
        return Err(ApiError::InvalidField {
            field: "subject",
            reason: "not a BridgeMint".into(),
        });
    };
    let engine = match bridge_gates(state, false) {
        Ok(engine) => engine,
        Err(resp) => return Ok(resp),
    };
    let expected = engine
        .pending_mint(source_ledger_id, lock_block_id)
        .await
        .map_err(|e| ApiError::Internal {
            reason: format!("bridge lock: {e:#}"),
        })?;
    match expected {
        Some((dest, payload)) if dest == dest_ledger && payload == *mint => {}
        Some(_) => {
            return Err(ApiError::InvalidField {
                field: "subject",
                reason: format!("not the mint lock {lock_block_id} gives on {dest_ledger}"),
            });
        }
        None => {
            return Err(ApiError::NotFound {
                kind: "bridge lock",
                id: lock_block_id.clone(),
            });
        }
    }
    Ok(retry_reply(state, &engine, source_ledger_id, lock_block_id, Some(authorization)).await)
}

/// Gardes communes au transfert et à sa relance : mode restreint, multi-ledger
/// actif, et — pour du PMS natif (`native`) — le kill-switch d'émission.
fn bridge_gates(state: &AppState, native: bool) -> Result<BridgeEngine, axum::response::Response> {
    // Mode restreint (2.10) : le bridge est fermé, y compris à l'opérateur.
    // Un transfert cross-ledger fait SORTIR l'actif de la boucle ; l'autoriser
    // parce que « c'est l'admin » viderait l'engagement de son sens — c'est
    // justement l'opérateur que l'engagement contraint. Refus AVANT la
    // vérification d'activation du bridge, pour que le message soit celui du
    // mode restreint et non « multi-ledger not enabled ».
    if state.is_restricted() {
        return Err(ApiError::RestrictedMode { surface: "bridge" }.into_response());
    }

    let Some(engine) = bridge_engine(state) else {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "multi-ledger not enabled"})),
        )
            .into_response());
    };

    // Kill-switch d'émission (gouvernance) — defense-in-depth. Un transfert
    // cross-ledger de PMS NATIF (`asset_id = None`) forge un `BridgeMint` non
    // gaté par `EmissionGate` ; tant que la réconciliation lock↔mint du bridge
    // n'est pas durcie, un `mint_enabled = false` doit aussi le bloquer (sinon
    // l'opérateur croit l'émission stoppée alors que le bridge peut encore créer
    // du PMS natif). Les transferts d'assets custom (token_id défini) ne sont pas
    // de l'émission de PMS natif → non gatés.
    if native && !native_mint_enabled(state) {
        return Err(native_mint_disabled());
    }

    Ok(engine)
}

/// Kill-switch d'émission de la gouvernance (`mint_enabled`). Config
/// illisible ⇒ coupé (fail-closed).
fn native_mint_enabled(state: &AppState) -> bool {
    state
        .store
        .get_runtime_config()
        .map(|c| c.mint_enabled)
        .unwrap_or(false)
}

fn native_mint_disabled() -> axum::response::Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({"error": "native mint is disabled by governance"})),
    )
        .into_response()
}

/// GET /v1/bridge/links — Liste tous les ponts
pub async fn list_bridge_links(State(state): State<AppState>) -> impl IntoResponse {
    let Some(engine) = bridge_engine(&state) else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "multi-ledger not enabled"})),
        )
            .into_response();
    };

    match engine.list_bridges() {
        Ok(links) => (StatusCode::OK, Json(json!({"links": links}))).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": e.to_string()})),
        )
            .into_response(),
    }
}

/// GET /v1/bridge/status/{lock_block_id} — Statut d'un transfert
pub async fn bridge_status(
    State(state): State<AppState>,
    axum::extract::Path(lock_block_id): axum::extract::Path<String>,
) -> impl IntoResponse {
    let Some(engine) = bridge_engine(&state) else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "multi-ledger not enabled"})),
        )
            .into_response();
    };

    match engine.transfer_status(&lock_block_id) {
        Ok(Some(mint_id)) => (
            StatusCode::OK,
            Json(json!({
                "lock_block_id": lock_block_id,
                "mint_block_id": mint_id,
                "status": "completed"
            })),
        )
            .into_response(),
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(json!({
                "lock_block_id": lock_block_id,
                "status": "not_found"
            })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": e.to_string()})),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::Decimal;
    use std::str::FromStr;

    #[test]
    fn zero_means_disabled() {
        let r = validate_cross_ledger_multiplier(0.0);
        println!("multiplier=0.0 -> {:?}", r);
        assert!(matches!(r, Ok(None)));
    }

    #[test]
    fn valid_positive_finite_values_are_accepted() {
        for (input, expected) in [(2.0, "2"), (0.5, "0.5"), (1.0, "1"), (10.25, "10.25")] {
            let r = validate_cross_ledger_multiplier(input);
            println!("multiplier={} -> {:?}", input, r);
            let dec = r.expect("should be Ok").expect("should be Some");
            assert_eq!(dec, Decimal::from_str(expected).unwrap());
        }
    }

    #[test]
    fn nan_is_rejected() {
        let r = validate_cross_ledger_multiplier(f64::NAN);
        println!("multiplier=NaN -> {:?}", r);
        assert_eq!(r, Err("value is NaN"));
    }

    #[test]
    fn positive_infinity_is_rejected() {
        let r = validate_cross_ledger_multiplier(f64::INFINITY);
        println!("multiplier=+Inf -> {:?}", r);
        assert_eq!(r, Err("value is infinite"));
    }

    #[test]
    fn negative_infinity_is_rejected() {
        let r = validate_cross_ledger_multiplier(f64::NEG_INFINITY);
        println!("multiplier=-Inf -> {:?}", r);
        assert_eq!(r, Err("value is infinite"));
    }

    #[test]
    fn negative_finite_is_rejected() {
        let r = validate_cross_ledger_multiplier(-1.5);
        println!("multiplier=-1.5 -> {:?}", r);
        assert_eq!(r, Err("value is negative"));
    }

    #[test]
    fn negative_zero_is_treated_as_zero() {
        // -0.0 == 0.0 in IEEE-754; our contract says "0 = disabled",
        // not "0 = invalid config". -0.0 must not be rejected.
        let r = validate_cross_ledger_multiplier(-0.0);
        println!("multiplier=-0.0 -> {:?}", r);
        assert!(matches!(r, Ok(None)));
    }

    #[test]
    fn huge_value_that_overflows_decimal_is_rejected() {
        // f64::MAX is well beyond Decimal's ~7.9e28 range.
        let r = validate_cross_ledger_multiplier(f64::MAX);
        println!("multiplier=f64::MAX -> {:?}", r);
        assert_eq!(r, Err("value cannot be represented as Decimal"));
    }

    #[test]
    fn bridge_from_address_control_proof() {
        use pms_wallet::{SignerBackend, Wallet};
        let net = "pms-bridge-test";
        let owner = Wallet::generate();
        let from = owner.get_address("8e");
        let mk = |from: &str| BridgeTransferRequest {
            from_ledger: "main".into(),
            to_ledger: "eden".into(),
            from_address: from.into(),
            to_address: "8e1destination".into(),
            amount: "10".into(),
            asset_id: None,
        };
        let req = mk(&from);
        let ts = pms_utils::ts_ms() as i64;
        let msg = bridge_transfer_signing_message(
            net,
            &req.from_ledger,
            &req.to_ledger,
            &req.from_address,
            &req.to_address,
            &req.amount,
            None,
            ts,
        );
        let sig = owner.sign(&msg).unwrap();

        // Valid proof of control → true.
        assert!(
            from_address_control_proven(net, &req, &owner.public_key_hex, &sig, ts),
            "owner's valid signature must prove control of from_address"
        );

        // A key that does NOT derive to from_address (attacker) → false, even with
        // a cryptographically valid signature. THIS is the drain vector closed.
        let attacker = Wallet::generate();
        let atk_sig = attacker.sign(&msg).unwrap();
        assert!(
            !from_address_control_proven(net, &req, &attacker.public_key_hex, &atk_sig, ts),
            "a non-owner key must NOT prove control of from_address"
        );

        // Tampered request (amount differs from what was signed) → false.
        let mut tampered = mk(&from);
        tampered.amount = "999".into();
        assert!(
            !from_address_control_proven(net, &tampered, &owner.public_key_hex, &sig, ts),
            "the signature must bind the transfer amount"
        );

        // Stale ts (valid sig over an old ts) → false (freshness window).
        let stale = ts - 3_600_000;
        let msg_stale = bridge_transfer_signing_message(
            net,
            &req.from_ledger,
            &req.to_ledger,
            &req.from_address,
            &req.to_address,
            &req.amount,
            None,
            stale,
        );
        let sig_stale = owner.sign(&msg_stale).unwrap();
        assert!(
            !from_address_control_proven(net, &req, &owner.public_key_hex, &sig_stale, stale),
            "stale timestamp must fail the freshness window"
        );
    }
}
