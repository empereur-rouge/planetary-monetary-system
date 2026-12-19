use crate::api::AppState;
use crate::helper::is_admin_authorized;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use pms_types_payload::TokenMetadata;
use serde::Deserialize;
use serde_json::json;

// ═══════════════════════════════════════════════════════════════════════════════
// Public endpoints (client-facing)
// ═══════════════════════════════════════════════════════════════════════════════

/// GET /v1/tokens — Liste tous les tokens enregistrés.
pub async fn list_tokens(State(state): State<AppState>) -> impl IntoResponse {
    match state.store.list_tokens() {
        Ok(tokens) => (StatusCode::OK, Json(json!({ "tokens": tokens }))),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("failed to list tokens: {}", e) })),
        ),
    }
}

/// GET /v1/tokens/:asset_id — Info d'un token spécifique.
pub async fn get_token(
    State(state): State<AppState>,
    Path(asset_id): Path<String>,
) -> impl IntoResponse {
    match state.store.get_token(&asset_id) {
        Ok(Some(meta)) => (StatusCode::OK, Json(json!(meta))),
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("token not found: {}", asset_id) })),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("failed to get token: {}", e) })),
        ),
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// Admin endpoints (coordinator only)
// ═══════════════════════════════════════════════════════════════════════════════

#[derive(Debug, Deserialize)]
pub struct CreateTokenRequest {
    pub asset_id: String,
    pub symbol: String,
    pub name: String,
    pub decimals: u8,
    #[serde(default)]
    pub max_supply: Option<String>,
    /// Demurrage opt-in (protocole 2.5) : décote en bps par jour plein.
    /// Absent ou 0 = pas de demurrage.
    #[serde(default)]
    pub demurrage_bps_per_day: Option<u32>,
    /// Mint collatéralisé (protocole 2.3 v2) : adresse de réserve (même
    /// ledger). Exige collateral_ratio_bps.
    #[serde(default)]
    pub collateral_address: Option<String>,
    /// Asset du collatéral (absent = natif du ledger).
    #[serde(default)]
    pub collateral_asset_id: Option<String>,
    /// Ratio de couverture en bps (10000 = 1:1). Requis avec collateral_address.
    #[serde(default)]
    pub collateral_ratio_bps: Option<u32>,
    /// Royalty de revente (protocole 2.7) : bps du prix reversés au bénéficiaire
    /// à chaque `MarketSettle` où ce token est l'`asset_sold`. Absent/0 = aucune.
    #[serde(default)]
    pub royalty_bps: Option<u32>,
    /// Politique de sponsorisation du gaz (protocole 2.9). Tous les champs sont
    /// optionnels ; absents ⇒ pas de sponsorisation (comportement historique).
    #[serde(flatten)]
    pub sponsor: crate::api_fn::sponsor::SponsorPolicyInput,
    /// Bénéficiaire de la royalty (Bech32). Absent ⇒ défaut = créateur (coordinateur).
    #[serde(default)]
    pub royalty_beneficiary: Option<String>,
}

/// POST /admin/tokens/create — Crée un nouveau token.
///
/// Le coordinator enregistre le token dans le registre et émet un bloc TokenCreate.
pub async fn admin_create_token(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateTokenRequest>,
) -> impl IntoResponse {
    if !is_admin_authorized(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unauthorized" })),
        );
    }

    // Validate asset_id format (alphanumeric lowercase, 1-32 chars)
    if req.asset_id.is_empty()
        || req.asset_id.len() > 32
        || !req
            .asset_id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(
                json!({ "error": "asset_id must be 1-32 chars, lowercase alphanumeric or underscore" }),
            ),
        );
    }

    // Check if token already exists
    match state.store.get_token(&req.asset_id) {
        Ok(Some(_)) => {
            return (
                StatusCode::CONFLICT,
                Json(json!({ "error": format!("token already exists: {}", req.asset_id) })),
            );
        }
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("registry check failed: {}", e) })),
            );
        }
        Ok(None) => {} // OK, token doesn't exist yet
    }

    // Get coordinator address as creator
    let settings = &*state.settings;
    let coordinator_pk = match &settings.validation.coordinator_public_key {
        Some(pk) => pk.clone(),
        None => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "coordinator public key not configured" })),
            );
        }
    };

    // Politique de sponsorisation (2.9) : format + couloir gouverné. Le registre
    // re-valide le format ; le couloir n'existe qu'ici (config runtime).
    if let Err(e) = req.sponsor.validate(&state) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": e.public_message() })),
        );
    }

    let metadata = TokenMetadata {
        // Tout actif naît OUVERT (2.10 P4). Le graver est un acte explicite
        // et séparé (`AssetTransferPolicySet`) : un actif ne devient jamais
        // restreint par un défaut de configuration.
        transfer_policy: pms_types_payload::TransferPolicy::Open,
        asset_id: req.asset_id.clone(),
        symbol: req.symbol,
        name: req.name,
        decimals: req.decimals,
        max_supply: req.max_supply,
        creator: coordinator_pk.clone(),
        mint_authority: coordinator_pk,
        demurrage_bps_per_day: req.demurrage_bps_per_day.filter(|bps| *bps > 0),
        collateral_address: req.collateral_address.clone(),
        collateral_asset_id: req.collateral_asset_id.clone(),
        collateral_ratio_bps: req.collateral_ratio_bps,
        royalty_bps: req.royalty_bps.filter(|bps| *bps > 0),
        royalty_beneficiary: req.royalty_beneficiary.clone(),
        royalty_version: 0,
        gas_rate: req.sponsor.gas_rate.clone(),
        gas_sponsor_mode: req.sponsor.gas_sponsor_mode,
        sponsor_limits: req.sponsor.sponsor_limits.clone(),
        sponsor_version: 0,
    };

    // Register in the token registry (RocksDB)
    if let Err(e) = state.store.register_token(&metadata) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("failed to register token: {}", e) })),
        );
    }

    // Franchise d'amorçage (2.9 §7) : sans elle, un asset sponsorisé neuf est
    // bloqué en écriture tant que son émetteur n'a pas déposé — l'œuf et la
    // poule. Dérivable du bloc de création, donc pas de bloc dédié.
    crate::api_fn::sponsor::grant_bootstrap_franchise(&state, &req.asset_id);

    // Create TokenCreate block on-chain
    use pms_storage::PutResult;
    use pms_types_block::Block;
    use pms_types_payload::{PayloadEnvelope, PlainPayload};
    use pms_utils::check_pow::check_pow_leading_zero_bits;
    use pms_utils::compute_block_id;
    use pms_wallet::SignerBackend;
    use pms_wallet::signing_wire::canonical_wireblock_message;
    use pms_wire::WireBlock;
    use rust_decimal::Decimal;

    let node_wallet = &state.node_wallet;

    let parent_id = match state.srv.adapter_arc().top_tips(1).await {
        Ok(tips) if !tips.is_empty() => tips[0].clone(),
        _ => {
            // Token registered in RocksDB but no DAG tip - return success with warning
            tracing::warn!("[ADMIN] Token created but no DAG tip for on-chain block");
            return (
                StatusCode::CREATED,
                Json(json!({
                    "status": "ok",
                    "token": metadata,
                    "warning": "no DAG tip available for on-chain TokenCreate block"
                })),
            );
        }
    };

    let tc_payload = PlainPayload::TokenCreate(metadata.clone());
    let mut block = Block {
        id: String::new(),
        parents: vec![parent_id],
        payload: Some(PayloadEnvelope::Plain(tc_payload)),
        nonce: 0,
        metadata: Some(pms_types_block::BlockMetadata {
            description: Some(format!(
                "TokenCreate: {} ({})",
                metadata.asset_id, metadata.symbol
            )),
            ..Default::default()
        }),
        signer_pk: None,
        signature: None,
    };
    block.id = compute_block_id(&block.parents, &block.payload, block.nonce);

    let min_bits = state.srv.adapter_arc().min_pow_leading_zero_bits();
    if min_bits > 0 {
        while !check_pow_leading_zero_bits(&block.id, min_bits) {
            block.nonce += 1;
            block.id = compute_block_id(&block.parents, &block.payload, block.nonce);
        }
    }

    let payload_json = match serde_json::to_string(&block.payload) {
        Ok(j) => j,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("failed to serialize TokenCreate payload: {}", e) })),
            );
        }
    };

    let mut wb = WireBlock {
        id: block.id.clone(),
        parents: block.parents.clone(),
        payload_json: Some(payload_json),
        nonce: block.nonce,
        network_id: state._cfg.network.network_id.clone(),
        protocol_version: state._cfg.network.protocol_version as u16,
        signer_pk_hex: node_wallet.encoded_public_key(),
        signature_hex: String::new(),
        metadata: block.metadata.clone(),
    };

    let msg = canonical_wireblock_message(&wb);
    match node_wallet.sign(&msg) {
        Ok(sig) => wb.signature_hex = sig,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("failed to sign TokenCreate block: {}", e) })),
            );
        }
    }

    let block_id = wb.id.clone();
    match state.srv.adapter_arc().persist_block(&wb).await {
        Ok(PutResult::Inserted) => {
            crate::metrics::BLOCKS_PERSISTED
                .with_label_values(&[&state.ledger_id])
                .inc();
            let _ = state.srv.enqueue_broadcast(wb.id.clone()).await;
        }
        Ok(_) => {} // AlreadyExists or Rejected - token is still registered in RocksDB
        Err(e) => {
            tracing::warn!("[ADMIN] TokenCreate block persist failed: {}", e);
        }
    }

    // Charge creation fee (if configured)
    let creation_fee_dec = crate::api_fn::tx_helpers::load_token_creation_fee(
        &state.store,
        Some(&state.effective_fees),
    )
    .unwrap_or(Decimal::ZERO);

    if creation_fee_dec > Decimal::ZERO {
        crate::api_fn::tx_helpers::accumulate_tx_fee(&state, creation_fee_dec).await;
        tracing::info!(
            "[ADMIN] Token creation fee {} PMS accumulated in pool for {}",
            creation_fee_dec,
            metadata.asset_id
        );
    }

    tracing::info!(
        "[ADMIN] Token created on-chain: {} ({}) block={}",
        metadata.asset_id,
        metadata.symbol,
        &block_id[..16.min(block_id.len())]
    );

    (
        StatusCode::CREATED,
        Json(json!({
            "status": "ok",
            "token": metadata,
            "block_id": block_id,
            "creation_fee": creation_fee_dec.to_string()
        })),
    )
}

#[derive(Debug, Deserialize)]
pub struct MintTokenRequest {
    pub asset_id: String,
    pub to: String,
    pub amount: String,
}

/// POST /admin/tokens/mint — Mint des tokens custom pour un destinataire.
///
/// Le coordinator crée un bloc Mint avec l'asset_id spécifié.
pub async fn admin_mint_token(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<MintTokenRequest>,
) -> impl IntoResponse {
    use pms_storage::PutResult;
    use pms_types::TxOutput;
    use pms_types_block::Block;
    use pms_types_payload::{PayloadEnvelope, PlainPayload};
    use pms_utils::check_pow::check_pow_leading_zero_bits;
    use pms_utils::compute_block_id;
    use pms_wallet::SignerBackend;
    use pms_wallet::signing_wire::canonical_wireblock_message;
    use pms_wire::WireBlock;
    use rust_decimal::Decimal;

    if !is_admin_authorized(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unauthorized" })),
        );
    }

    // Fail-fast : refuser un `to` non canonique (sinon fonds mintés indépensables).
    if let Some(rejection) = crate::api_fn::recipient::reject_bad_recipient(&req.to) {
        return rejection;
    }

    // Validate amount
    let amount_dec = match Decimal::from_str_exact(&req.amount) {
        Ok(d) if d > Decimal::ZERO => d,
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "amount must be a positive decimal" })),
            );
        }
    };

    // Check token exists in registry
    let token_meta = match state.store.get_token(&req.asset_id) {
        Ok(Some(meta)) => meta,
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": format!("token not found: {}", req.asset_id) })),
            );
        }
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("registry lookup failed: {}", e) })),
            );
        }
    };

    // Check max_supply if defined
    if let Some(ref max_supply_str) = token_meta.max_supply {
        if let Ok(max_supply) = Decimal::from_str_exact(max_supply_str) {
            let adapter = state.srv.adapter_arc();
            let (current_supply, _) = adapter
                .circulating_supply_by_asset(Some(&req.asset_id))
                .await;

            if current_supply + amount_dec > max_supply {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(json!({
                        "error": "would exceed max supply",
                        "current_supply": current_supply.to_string(),
                        "requested": amount_dec.to_string(),
                        "max_supply": max_supply_str
                    })),
                );
            }
        }
    }

    // Compute mint fee (if configured)
    // Assiette NATIVE : le fee de mint est payé en PMS (output `asset_id: None`
    // plus bas), or `amount_dec` est libellé en unités de `req.asset_id`. Le
    // taxer proportionnellement reviendrait à facturer `ratio × N unités` en
    // PMS — minter 1 000 000 EDN aurait coûté `mint_fee_ratio × 1 000 000` PMS.
    // Même règle que les transferts, cf. `native_taxable_for_transfer`.
    let mint_fee_dec = if let Some(mint_fee_policy) =
        crate::api_fn::tx_helpers::load_mint_fee_policy(&state.store, Some(&state.effective_fees))
    {
        crate::api_fn::tx_helpers::compute_protocol_fee(&mint_fee_policy, Decimal::ZERO)
    } else {
        Decimal::ZERO
    };

    // Build Mint block
    let mut outputs = vec![TxOutput::new(
        req.to.clone(),
        amount_dec.to_string(),
        Some(req.asset_id.clone()),
    )];

    // Add fee output if configured (fee always in PMS native token).
    // Routes through coord shards when sharding is enabled — see
    // AppState::fee_recipient_address.
    //
    // Ce frais n'est PAS payé par un input : c'est du PMS natif créé de rien.
    // Sous `closed_loop`, le consensus refuse tout PMS natif sans voie
    // budgétée — on n'ajoute donc pas cette sortie (le mint de token passe, le
    // frais n'est pas perçu). Hors `closed_loop`, comportement inchangé.
    if mint_fee_dec > Decimal::ZERO
        && state.launch_profile() != pms_config::LaunchProfile::ClosedLoop
    {
        if let Some(addr) = state.fee_recipient_address() {
            outputs.push(TxOutput::new(addr, mint_fee_dec.to_string(), None));
        }
    }

    let mint_payload = PlainPayload::Mint {
        claim: None,
        outputs: outputs.clone(),
    };

    // Resolve parent
    let parent_id = match state.srv.adapter_arc().top_tips(1).await {
        Ok(tips) if !tips.is_empty() => tips[0].clone(),
        _ => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "error": "no tips available (DAG not initialized)" })),
            );
        }
    };

    let node_wallet = &state.node_wallet;

    let mut block = Block {
        id: String::new(),
        parents: vec![parent_id],
        payload: Some(PayloadEnvelope::Plain(mint_payload)),
        nonce: 0,
        metadata: Some(pms_types_block::BlockMetadata {
            description: Some(format!(
                "Token mint: {} {} to {}",
                amount_dec, req.asset_id, req.to
            )),
            ..Default::default()
        }),
        signer_pk: None,
        signature: None,
    };
    block.id = compute_block_id(&block.parents, &block.payload, block.nonce);

    // PoW
    let min_bits = state.srv.adapter_arc().min_pow_leading_zero_bits();
    if min_bits > 0 {
        while !check_pow_leading_zero_bits(&block.id, min_bits) {
            block.nonce += 1;
            block.id = compute_block_id(&block.parents, &block.payload, block.nonce);
        }
    }

    // Build WireBlock & sign
    let payload_json = match serde_json::to_string(&block.payload) {
        Ok(j) => j,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("failed to serialize payload: {}", e) })),
            );
        }
    };

    let mut wb = WireBlock {
        id: block.id.clone(),
        parents: block.parents.clone(),
        payload_json: Some(payload_json),
        nonce: block.nonce,
        network_id: state._cfg.network.network_id.clone(),
        protocol_version: state._cfg.network.protocol_version as u16,
        signer_pk_hex: node_wallet.encoded_public_key(),
        signature_hex: String::new(),
        metadata: block.metadata.clone(),
    };

    let msg = canonical_wireblock_message(&wb);
    match node_wallet.sign(&msg) {
        Ok(sig) => wb.signature_hex = sig,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("failed to sign block: {}", e) })),
            );
        }
    }

    // Persist. The plain `Mint` payload is auto-applied to the UTXO set
    // by `persist_block` — calling `add_utxo` here would double-count
    // supply and evict the fresh entries from the LRU shard, destroying
    // the address index. See CLAUDE.md "UTXO Delta — Plain vs Encrypted".
    // This handler was missed by the v0.6.4 mass-fix; corrected in v0.7.20.
    match state.srv.adapter_arc().persist_block(&wb).await {
        Ok(PutResult::Inserted) => {
            crate::metrics::BLOCKS_PERSISTED
                .with_label_values(&[&state.ledger_id])
                .inc();
            let _ = state.srv.enqueue_broadcast(wb.id.clone()).await;

            // Accumulate mint fee in pool
            if mint_fee_dec > Decimal::ZERO {
                let mut pool = state.fee_pool.write().await;
                pool.add_fee(mint_fee_dec, &state.node_wallet.encoded_public_key());
            }

            tracing::info!(
                "[ADMIN] Token mint: {} {} to {} (fee: {} PMS)",
                amount_dec,
                req.asset_id,
                req.to,
                mint_fee_dec
            );

            (
                StatusCode::OK,
                Json(json!({
                    "status": "ok",
                    "block_id": wb.id,
                    "asset_id": req.asset_id,
                    "amount": amount_dec.to_string(),
                    "to": req.to,
                    "mint_fee": mint_fee_dec.to_string()
                })),
            )
        }
        Ok(PutResult::AlreadyExists) => (
            StatusCode::CONFLICT,
            Json(json!({ "error": "block already exists" })),
        ),
        Ok(PutResult::Rejected(reason)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "error": format!("block rejected: {}", reason) })),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("failed to persist mint block: {}", e) })),
        ),
    }
}
