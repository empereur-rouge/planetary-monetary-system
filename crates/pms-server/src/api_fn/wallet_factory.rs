use crate::api::AppState;
use crate::api_error::ApiError;
use crate::api_fn::tx_helpers;
use axum::Json;
use axum::extract::State;
use axum::response::IntoResponse;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use http::StatusCode;
use pms_contracts::engine::evaluate_transfer;
use pms_storage::{ConfigStorage, PutResult};
use pms_storage::{SponsorAllowlistStorage, SponsorPoolStorage};
use pms_types::{Transaction, TxInput, TxOutput};
use pms_types_payload::{EncryptedPayload, PayloadEnvelope, PlainPayload};
use pms_wallet::SignerBackend;
use pms_wallet::Wallet;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;

// ════════════════════════════════════════════════════════════════════════════
// POST /v1/wallet/create — Génère un nouveau wallet et retourne les clés
// ════════════════════════════════════════════════════════════════════════════

#[derive(Debug, Deserialize)]
pub struct WalletCreateRequest {
    /// Import depuis une clé privée hex existante (optionnel)
    #[serde(default)]
    pub import_hex: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct WalletCreateResponse {
    pub address: String,
    pub private_key_b64: String,
    pub private_key_hex: String,
    pub public_key_hex: String,
    pub x25519_pub_hex: String,
    pub x25519_sk_hex: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mnemonic_words: Option<Vec<String>>,
}

pub async fn wallet_create(
    State(state): State<AppState>,
    body: Option<Json<WalletCreateRequest>>,
) -> impl IntoResponse {
    let hrp = &state.settings.address.hrp;

    let wallet = if let Some(Json(req)) = body {
        if let Some(hex_key) = req.import_hex {
            match Wallet::from_hex(&hex_key) {
                Ok(w) => w,
                Err(e) => {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "error": format!("invalid private key: {e}") })),
                    );
                }
            }
        } else {
            Wallet::generate()
        }
    } else {
        Wallet::generate()
    };

    let address = wallet.get_address(hrp);
    let priv_bytes = STANDARD.decode(&wallet.private_key_b64).unwrap_or_default();
    let private_key_hex = hex::encode(&priv_bytes);
    let x25519_sk_hex = wallet.x25519_sk_hex().unwrap_or_default();

    (
        StatusCode::OK,
        Json(json!(WalletCreateResponse {
            address,
            private_key_b64: wallet.private_key_b64,
            private_key_hex,
            public_key_hex: wallet.public_key_hex,
            x25519_pub_hex: wallet.x25519_pub_hex,
            x25519_sk_hex,
            mnemonic_words: wallet.mnemonic_words,
        })),
    )
}

// ════════════════════════════════════════════════════════════════════════════
// POST /v1/wallet/canonical-address — Adresse bech32m CANONIQUE d'une clé
//
// Un client (SDK) NE PEUT PAS calculer localement l'adresse bech32m canonique du
// nœud : le bech32m embarque la clé x25519 dérivée CÔTÉ NŒUD
// (`derive_x25519_pair_from_private_key_b64`), différente de la dérivation locale
// du SDK. Les chemins de dépense (`get_address`) dérivent cette forme nœud ; un
// client qui minte vers une bech32m calculée avec SA x25519 re-piégerait les
// fonds. Cet endpoint renvoie la forme canonique AUTORITAIRE (celle que le nœud
// dérive) pour que le client mint vers elle.
//
// Contrairement à `/v1/wallet/create` et `/admin/wallet/restore/*`, la réponse
// ne contient AUCUN secret (ni clé privée, ni x25519_sk, ni mnémonique) — juste
// des données publiques. Le body porte une clé privée (comme `send-simple` /
// `market/settle`) → NE JAMAIS logger le body.
// ════════════════════════════════════════════════════════════════════════════

/// Corps de `POST /v1/wallet/canonical-address`.
///
/// Fournir **soit** `private_key_b64` (base64, 32 octets) **soit**
/// `private_key_hex` (64 hex). **Secret sensible** — aucun logging du corps.
#[derive(Debug, Deserialize)]
pub struct CanonicalAddressRequest {
    /// Clé privée base64 (prioritaire si les deux sont fournis).
    #[serde(default)]
    pub private_key_b64: Option<String>,
    /// Clé privée hex (64 chars). Alternative à `private_key_b64`.
    #[serde(default)]
    pub private_key_hex: Option<String>,
}

/// Réponse **publique** (aucun secret) de `POST /v1/wallet/canonical-address`.
#[derive(Debug, Serialize)]
pub struct CanonicalAddressResponse {
    /// Adresse bech32m canonique — la forme que les chemins de dépense du nœud
    /// dérivent nativement. Minter vers elle garantit des fonds dépensables.
    pub address: String,
    /// Pubkey secp256k1 non-compressée hex (la forme `address` historique du SDK).
    pub public_key_hex: String,
    /// Pubkey x25519 hex telle que dérivée CÔTÉ NŒUD (embarquée dans `address`).
    pub x25519_pub_hex: String,
}

/// `POST /v1/wallet/canonical-address` — dérive l'adresse bech32m canonique
/// (+ pubkeys) d'une clé privée, **sans** renvoyer de secret. API-key-gated.
pub async fn wallet_canonical_address(
    State(state): State<AppState>,
    Json(req): Json<CanonicalAddressRequest>,
) -> Result<impl IntoResponse, crate::api_error::ApiError> {
    use crate::api_error::ApiError;
    let wallet = match (
        req.private_key_b64.as_deref(),
        req.private_key_hex.as_deref(),
    ) {
        (Some(b64), _) => wallet_from_b64(b64).map_err(|e| ApiError::InvalidField {
            field: "private_key_b64",
            reason: e,
        })?,
        (None, Some(hex_key)) => Wallet::from_hex(hex_key).map_err(|e| ApiError::InvalidField {
            field: "private_key_hex",
            reason: e,
        })?,
        (None, None) => {
            return Err(ApiError::InvalidField {
                field: "private_key_b64",
                reason: "private_key_b64 or private_key_hex is required".into(),
            });
        }
    };
    let hrp = &state.settings.address.hrp;
    Ok(Json(CanonicalAddressResponse {
        address: wallet.get_address(hrp),
        public_key_hex: wallet.public_key_hex.clone(),
        x25519_pub_hex: wallet.x25519_pub_hex.clone(),
    }))
}

// ════════════════════════════════════════════════════════════════════════════
// POST /admin/wallet/restore/mnemonic — Restaure un wallet depuis 24 mots BIP39
//
// AUDIT H-5 (v0.9.1) : custodial-by-design. Le client transmet sa mnémonique
// (secret long-terme) dans le body et le serveur la renvoie + les clés
// dérivées. Réservé au middleware admin (`require_local_or_admin`) — voir
// routes.rs `admin_recovery`. La dérivation sans transmission du secret est
// préférable côté SDK ; cet endpoint existe pour les flux custodial assumés.
// NE JAMAIS logger le body de cette requête.
// ════════════════════════════════════════════════════════════════════════════

/// Corps de `POST /admin/wallet/restore/mnemonic`.
///
/// **Secret sensible** : `mnemonic` est une phrase BIP39 long-terme. Endpoint
/// admin-gated (audit H-5). Aucun logging du corps.
#[derive(Debug, Deserialize)]
pub struct RestoreMnemonicRequest {
    /// 24 mots BIP39 séparés par des espaces
    pub mnemonic: String,
}

#[derive(Debug, Serialize)]
pub struct RestoreMnemonicResponse {
    pub address: String,
    pub private_key_b64: String,
    pub private_key_hex: String,
    pub public_key_hex: String,
    pub x25519_pub_hex: String,
    pub x25519_sk_hex: String,
    pub mnemonic_words: Vec<String>,
}

pub async fn wallet_restore_mnemonic(
    State(state): State<AppState>,
    Json(req): Json<RestoreMnemonicRequest>,
) -> impl IntoResponse {
    let hrp = &state.settings.address.hrp;
    let words: Vec<&str> = req.mnemonic.split_whitespace().collect();

    let wallet = match Wallet::from_word_list(&words) {
        Ok(w) => w,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("invalid mnemonic: {e}") })),
            );
        }
    };

    let address = wallet.get_address(hrp);
    let priv_bytes = STANDARD.decode(&wallet.private_key_b64).unwrap_or_default();
    let private_key_hex = hex::encode(&priv_bytes);
    let x25519_sk_hex = wallet.x25519_sk_hex().unwrap_or_default();
    let mnemonic_words = wallet
        .mnemonic_words
        .clone()
        .unwrap_or_else(|| words.iter().map(|w| w.to_string()).collect());

    (
        StatusCode::OK,
        Json(json!(RestoreMnemonicResponse {
            address,
            private_key_b64: wallet.private_key_b64,
            private_key_hex,
            public_key_hex: wallet.public_key_hex,
            x25519_pub_hex: wallet.x25519_pub_hex,
            x25519_sk_hex,
            mnemonic_words,
        })),
    )
}

// ════════════════════════════════════════════════════════════════════════════
// POST /admin/wallet/restore/private-key — Restaure un wallet depuis une clé privée hex
//
// AUDIT H-5 (v0.9.1) : custodial-by-design, admin-gated (voir restore/mnemonic).
// NE JAMAIS logger le body.
// ════════════════════════════════════════════════════════════════════════════

/// Corps de `POST /admin/wallet/restore/private-key`.
///
/// **Secret sensible** : `private_key_hex` est une clé privée ECDSA long-terme.
/// Endpoint admin-gated (audit H-5). Aucun logging du corps.
#[derive(Debug, Deserialize)]
pub struct RestorePrivateKeyRequest {
    /// Clé privée hexadécimale (64 chars = 32 bytes)
    pub private_key_hex: String,
}

pub async fn wallet_restore_private_key(
    State(state): State<AppState>,
    Json(req): Json<RestorePrivateKeyRequest>,
) -> impl IntoResponse {
    let hrp = &state.settings.address.hrp;

    let wallet = match Wallet::from_hex(&req.private_key_hex) {
        Ok(w) => w,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("invalid private key: {e}") })),
            );
        }
    };

    let address = wallet.get_address(hrp);
    let x25519_sk_hex = wallet.x25519_sk_hex().unwrap_or_default();

    (
        StatusCode::OK,
        Json(json!(WalletCreateResponse {
            address,
            private_key_b64: wallet.private_key_b64,
            private_key_hex: req.private_key_hex,
            public_key_hex: wallet.public_key_hex,
            x25519_pub_hex: wallet.x25519_pub_hex,
            x25519_sk_hex,
            mnemonic_words: None,
        })),
    )
}

// ════════════════════════════════════════════════════════════════════════════
// POST /v1/wallet/send-simple — One-shot custodial send (prepare + sign + send)
// ════════════════════════════════════════════════════════════════════════════

#[derive(Debug, Deserialize)]
pub struct SendSimpleRequest {
    /// Clé privée base64 de l'expéditeur
    pub private_key_b64: String,
    /// Adresse Bech32 du destinataire
    pub to: String,
    /// Montant à envoyer (string décimale)
    pub amount: String,
    /// Asset ID (None = PMS natif)
    #[serde(default)]
    pub asset_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SendSimpleResponse {
    pub block_id: String,
    /// Frais de gas PMS
    pub fee: String,
    /// Frais de transfert smart contract (dans le même asset que le transfert).
    /// `"0"` si aucun contrat de transfert n'est actif.
    pub transfer_fee: String,
}

// ════════════════════════════════════════════════════════════════════════════
// POST /admin/faucet — Mint native PMS to an address (testnet/dev faucet)
// ════════════════════════════════════════════════════════════════════════════

#[derive(Debug, Deserialize)]
pub struct FaucetRequest {
    /// Adresse Bech32 du destinataire
    pub to: String,
    /// Montant à minter (string décimale)
    pub amount: String,
    /// Time-lock optionnel (protocole 2.1, timestamp UNIX ms) : l'UTXO minté
    /// est indépensable avant cette échéance. Usages : vesting, constitution
    /// d'une réserve de collatéral (mint collatéralisé 2.3 v2).
    #[serde(default)]
    pub locked_until: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct FaucetResponse {
    pub block_id: String,
    pub amount: String,
}

/// `POST /admin/faucet` — mint de PMS natif de développement.
///
/// Disponible en mode réseau `dev` et `testnet`, **jamais** en `mainnet` ni sous
/// le profil `closed_loop` (0.35.0 A3) : sinon `403` + code `3075`. Le consensus
/// refuse de toute façon un mint `Faucet` sous `closed_loop`.
pub async fn faucet_mint(
    State(state): State<AppState>,
    Json(req): Json<FaucetRequest>,
) -> axum::response::Response {
    use crate::api_error::ApiError;
    if state._cfg.network.mode.is_prod() {
        return ApiError::FaucetUnavailable {
            reason: "network mode",
        }
        .into_response();
    }
    if state.launch_profile() == pms_config::LaunchProfile::ClosedLoop {
        return ApiError::FaucetUnavailable {
            reason: "closed_loop",
        }
        .into_response();
    }
    faucet_mint_inner(state, req).await.into_response()
}

async fn faucet_mint_inner(state: AppState, req: FaucetRequest) -> impl IntoResponse {

    // 0.5) Kill-switch d'émission (gouvernance) — `mint_enabled = false` coupe
    // TOUTE émission de PMS natif, faucet inclus (c'est une voie de mint natif).
    // Cohérent avec le check dans `EmissionGate::reserve`.
    if let Ok(cfg) = state.store.get_runtime_config() {
        if !cfg.mint_enabled {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "error": "native mint is disabled by governance" })),
            );
        }
    }

    // 0.9) Fail-fast : `to` doit être une forme d'adresse dépensable (sinon
    // fonds mintés indépensables — cf. `recipient::validate_recipient_address`).
    if let Some(rejection) = crate::api_fn::recipient::reject_bad_recipient(&req.to) {
        return rejection;
    }

    // 1) Parse amount
    let amount_dec = match Decimal::from_str_exact(&req.amount) {
        Ok(d) if d > Decimal::ZERO => d,
        Ok(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "amount must be > 0" })),
            );
        }
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "invalid amount decimal format" })),
            );
        }
    };

    // 2) Build Mint payload (time-locké si demandé)
    let mint_output = match req.locked_until {
        Some(until) => TxOutput::new_locked(req.to.clone(), amount_dec.to_string(), None, until),
        None => TxOutput::new(req.to.clone(), amount_dec.to_string(), None),
    };

    let mint_payload = PlainPayload::Mint {
        claim: Some(pms_types::MintClaim::Faucet),
        outputs: vec![mint_output.clone()],
    };
    let payload = Some(PayloadEnvelope::Plain(mint_payload));

    // 3) Get parents
    let settings = &*state.settings;
    let parents = match tx_helpers::get_block_parents(&state.store, settings).await {
        Ok(p) => p,
        Err(e) => {
            return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({ "error": e })));
        }
    };

    // 4) Forge block + PoW + sign
    let adapter = state.srv.adapter_arc();
    let wb = match tx_helpers::forge_and_sign_block(
        payload,
        parents,
        &adapter,
        &state.node_wallet,
        settings,
        Some("Faucet mint"),
    )
    .await
    {
        Ok(wb) => wb,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e })),
            );
        }
    };

    // 5) Persist + broadcast
    // NOTE: Do NOT call apply_utxo_delta here — PlainPayload::Mint is a plain payload,
    // so persist_block() already constructs the UtxoDelta and applies it via apply_diff().
    // Calling apply_utxo_delta again would double-count supply AND destroy the address
    // index (LRU re-insert evicts the existing entry, then addr_index_remove deletes the
    // outpoint that addr_index_add just re-added).
    match tx_helpers::persist_and_broadcast(&state, &wb).await {
        Ok(PutResult::Inserted) => (
            StatusCode::CREATED,
            Json(json!(FaucetResponse {
                block_id: wb.id,
                amount: amount_dec.to_string(),
            })),
        ),
        Ok(PutResult::AlreadyExists) => (
            StatusCode::CONFLICT,
            Json(json!({ "error": "block already exists" })),
        ),
        Ok(PutResult::Rejected(reason)) => match crate::api_error::ApiError::from_consensus_rejection(&reason) {
            Some(e) => e.into_json_reply(),
            None => (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("rejected: {reason}") })),
            ),
        },
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e })),
        ),
    }
}

/// Reconstruit un Wallet depuis private_key_b64
pub fn wallet_from_b64(priv_b64: &str) -> Result<Wallet, String> {
    let priv_bytes = STANDARD
        .decode(priv_b64)
        .map_err(|e| format!("invalid base64: {e}"))?;
    let priv_hex = hex::encode(&priv_bytes);
    Wallet::from_hex(&priv_hex)
}

/// Réponse d'un refus de sponsorisation, au format d'erreur stable du projet.
///
/// Factorise ce que le chemin de refus historique faisait déjà en ligne, pour
/// que les pré-contrôles P4b (allowlist, quota par adresse) rendent exactement
/// la même forme : `{"code": NNNN, "message": "..."}` + le statut de la
/// variante, avec le détail interne loggé et jamais exposé.
fn sponsor_refusal(e: ApiError) -> (axum::http::StatusCode, Json<serde_json::Value>) {
    let (code, msg) = (e.code(), e.public_message());
    tracing::info!("send-simple refused: {}", e.internal_detail());
    (
        e.http_status(),
        Json(json!({ "code": code, "message": msg })),
    )
}

pub async fn wallet_send_simple(
    State(state): State<AppState>,
    Json(req): Json<SendSimpleRequest>,
) -> impl IntoResponse {
    // ════════════════════════════════════════════════════════════════════

    // ════════════════════════════════════════════════════════════════════
    // 1) Reconstruire le wallet depuis la clé privée
    // ════════════════════════════════════════════════════════════════════
    let sender_wallet = match wallet_from_b64(&req.private_key_b64) {
        Ok(w) => w,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("invalid wallet key: {e}") })),
            );
        }
    };

    let hrp = &state.settings.address.hrp;
    let from_address = sender_wallet.get_address(hrp);
    // Formes d'adresse-propriétaire équivalentes du sender (canonique bech32m
    // d'abord, puis pubkey hex brute côté SDK) : la coin-selection les unit pour
    // dépenser des fonds mintés vers l'une OU l'autre forme (fonds « piégés »).
    let from_forms = pms_wallet::spend_address_forms(
        hrp,
        &sender_wallet.public_key_hex,
        &sender_wallet.x25519_pub_hex,
    );

    // Fail-fast : le destinataire doit être une forme d'adresse dépensable
    // (sinon les fonds envoyés seraient piégés chez le destinataire).
    if let Some(rejection) = crate::api_fn::recipient::reject_bad_recipient(&req.to) {
        return rejection;
    }

    // ════════════════════════════════════════════════════════════════════
    // 2) Parse et validation du montant
    // ════════════════════════════════════════════════════════════════════
    let amount_dec = match Decimal::from_str_exact(&req.amount) {
        Ok(d) if d > Decimal::ZERO => d,
        Ok(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "amount must be > 0" })),
            );
        }
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "invalid amount decimal format" })),
            );
        }
    };

    // ════════════════════════════════════════════════════════════════════
    // 3) Charger la policy de frais
    // ════════════════════════════════════════════════════════════════════
    let settings = &*state.settings;

    let mut fee_dec = tx_helpers::quote_transfer_fee(
        &state.store,
        &state.tps_tracker,
        req.asset_id.as_deref(),
        amount_dec,
    );

    // ════════════════════════════════════════════════════════════════════
    // 3.a) Évaluer les contrats de frais de transfert (smart contract fees)
    // ════════════════════════════════════════════════════════════════════
    let transfer_fees = evaluate_transfer(
        state.contract_store.as_ref(),
        &state.ledger_id,
        req.asset_id.as_deref(),
        amount_dec,
    );
    let total_transfer_fee: Decimal = transfer_fees.iter().map(|f| f.fee_amount).sum();

    let total_needed = if req.asset_id.is_some() {
        amount_dec + total_transfer_fee
    } else {
        amount_dec + fee_dec + total_transfer_fee
    };

    // ════════════════════════════════════════════════════════════════════
    // 4) Récupérer les UTXOs + Coin Selection
    // ════════════════════════════════════════════════════════════════════
    let adapter = state.srv.adapter_arc();

    let (selected_inputs, selected_sum) =
        match tx_helpers::select_utxos_multi(&adapter, &from_forms, total_needed, &req.asset_id)
            .await
        {
            Ok(r) => r,
            Err(e) => {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(json!({ "error": e })),
                );
            }
        };

    // ════════════════════════════════════════════════════════════════════
    // 5) Build inputs
    // ════════════════════════════════════════════════════════════════════
    let mut tx_inputs: Vec<TxInput> = selected_inputs
        .iter()
        .map(|(output_id, _, _)| TxInput {
            out: output_id.clone(),
        })
        .collect();

    // PMS inputs for fee (custom token transfers).
    //
    // ─── Le waiver a disparu (protocole 2.9) ───────────────────────────────
    // Jusqu'en v0.32.0, un sender sans PMS voyait son frais SILENCIEUSEMENT
    // annulé. C'était censé résoudre l'amorçage d'un ledger custom (personne
    // n'a de PMS au jour 0), mais en pratique vider son solde PMS suffisait à
    // transiger gratuitement à l'infini.
    //
    // Désormais, quand l'utilisateur ne peut pas payer, c'est la RÉSERVE de
    // l'émetteur qui paie — si sa politique le prévoit et si elle a de quoi.
    // Sinon la transaction est REFUSÉE. Jamais gratuite.
    let mut pms_change = Decimal::ZERO;
    let mut sponsor_charge: Option<pms_types_economics::SponsorCharge> = None;
    if req.asset_id.is_some() && fee_dec > Decimal::ZERO {
        match tx_helpers::select_utxos_multi(&adapter, &from_forms, fee_dec, &None).await {
            Ok((pms_selected, pms_sum)) => {
                for (output_id, _, _) in &pms_selected {
                    tx_inputs.push(TxInput {
                        out: output_id.clone(),
                    });
                }
                pms_change = pms_sum - fee_dec;
            }
            Err(_) => {
                // L'utilisateur n'a pas de PMS : la réserve de l'émetteur
                // prend-elle le relais ? On re-cote avec `user_can_pay = false`
                // pour obtenir le verdict de payeur.
                let asset = req.asset_id.as_deref().unwrap_or_default();
                let quote = tx_helpers::quote_transfer_gas(
                    &state.store,
                    &state.tps_tracker,
                    Some(asset),
                    amount_dec,
                    false,
                );
                // Identité du dépensier : sert au quota par adresse ET à
                // l'allowlist. Normalisée comme au consensus — sinon la MÊME
                // clé détenue en bech32m et en pubkey-hex compterait pour deux
                // adresses, et le quota serait contournable en changeant de forme.
                let spender_id = pms_core::validations::ownership::address_identity(&from_address);
                let now_ms = pms_utils::ts_ms();
                let err = match quote.payer {
                    pms_economics::sponsored_gas::GasPayer::Pool => {
                        // Pré-contrôles des garde-fous P4b, dans le même esprit
                        // que celui du plafond journalier : ils ne DÉCIDENT pas
                        // (le consensus refait tout), ils rendent au client un
                        // code stable au lieu d'un rejet consensus en 400.
                        // Politique lue UNE fois : allowlist, quota par adresse
                        // et plafond journalier en sortent tous les trois.
                        let pol = state.store.resolve_asset_policy(asset).ok().flatten();
                        let allowlist_only = pol.as_ref().is_some_and(|p| p.allowlist_only);
                        if allowlist_only
                            && !state
                                .store
                                .is_sponsor_allowed(asset, &spender_id)
                                .unwrap_or(false)
                        {
                            // Message public volontairement indistinct de
                            // « pas éligible » : révéler « tu n'es pas sur
                            // l'allowlist » énumère la politique d'un émetteur.
                            return sponsor_refusal(ApiError::SponsorNotEligible {
                                asset_id: asset.to_string(),
                            });
                        }
                        let quota_full = pol
                            .as_ref()
                            .and_then(|p| p.per_address_daily_tx)
                            .is_some_and(|limit| {
                                adapter.sponsor_quota_used(asset, &spender_id, now_ms) >= limit
                            });
                        if quota_full {
                            return sponsor_refusal(ApiError::SponsorQuotaExceeded {
                                asset_id: asset.to_string(),
                            });
                        }
                        // Pré-contrôle COMPLET sur une copie : disponibilité ET
                        // plafond journalier. Le consensus refera le même
                        // contrôle (il ne fait jamais confiance au serveur),
                        // mais le faire ici évite de forger un bloc voué au
                        // rejet et rend un code d'erreur STABLE au client — un
                        // rejet consensus remonterait en 400 générique.
                        let cap = pol.as_ref().and_then(|p| p.daily_cap_pms);
                        let charge = state
                            .store
                            .get_sponsor_pool(asset)
                            .ok()
                            .flatten()
                            .map(|p| p.clone().try_charge(quote.fee, now_ms as i64, cap));
                        if matches!(charge, Some(Ok(()))) {
                            // La réserve couvre : la transaction ne brûle RIEN
                            // côté utilisateur, et la charge est transmise au
                            // persist (payload chiffré → le consensus ne peut
                            // pas la re-dériver lui-même).
                            fee_dec = Decimal::ZERO;
                            // Le dépensier (déjà normalisé en identité ci-dessus)
                            // est porté jusqu'au commit-point : c'est là que le
                            // quota par adresse (2.9 P4b) le décompte.
                            sponsor_charge = Some(pms_types_economics::SponsorCharge {
                                asset_id: asset.to_string(),
                                fee: quote.fee,
                                spender: spender_id,
                            });
                            None
                        } else if matches!(
                            charge,
                            Some(Err(
                                pms_types_economics::SponsorChargeError::DailyCapReached
                            ))
                        ) {
                            // La réserve a du fonds : c'est un garde-fou de
                            // l'émetteur, pas un épuisement. Code distinct pour
                            // que le client sache qu'un retry demain marchera.
                            Some(ApiError::SponsorQuotaExceeded {
                                asset_id: asset.to_string(),
                            })
                        } else {
                            Some(ApiError::SponsorPoolEmpty {
                                asset_id: asset.to_string(),
                            })
                        }
                    }
                    // Un garde-fou de l'émetteur a écarté la sponsorisation
                    // (poussière, frais au-dessus de sa borne), ou l'asset n'est
                    // pas sponsorisé du tout.
                    pms_economics::sponsored_gas::GasPayer::User => {
                        if quote.ineligible.is_some() {
                            Some(ApiError::SponsorNotEligible {
                                asset_id: asset.to_string(),
                            })
                        } else {
                            Some(ApiError::InsufficientBalance {
                                addr: from_address.clone(),
                                asset_id: None,
                                requested: fee_dec.to_string(),
                                available: "0".into(),
                            })
                        }
                    }
                };
                if let Some(e) = err {
                    return sponsor_refusal(e);
                }
            }
        }
    }

    // ════════════════════════════════════════════════════════════════════
    // 6) Build outputs
    // ════════════════════════════════════════════════════════════════════
    let mut tx_outputs: Vec<TxOutput> = Vec::new();

    // Destination
    tx_outputs.push(TxOutput::new(
        req.to.clone(),
        amount_dec.to_string(),
        req.asset_id.clone(),
    ));

    // Transfer fee outputs (smart contract) — same asset as the transfer
    for fee_result in &transfer_fees {
        tx_outputs.push(TxOutput::new(
            fee_result.beneficiary_address.clone(),
            fee_result.fee_amount.to_string(),
            req.asset_id.clone(),
        ));
    }

    // Change. `total_needed` includes `fee_dec` (native), so the change is
    // minored by the fee → `in − out = fee` (BURNED at source, phase 2b). No
    // gas-fee output to the coordinator/admin/shard anymore.
    let change = selected_sum - total_needed;
    if change > Decimal::ZERO {
        tx_outputs.push(TxOutput::new(
            from_address.clone(),
            change.to_string(),
            req.asset_id.clone(),
        ));
    }

    // PMS change (custom token). `pms_change = pms_sum − fee_dec`: the PMS gas
    // fee is burned (no fee output).
    if pms_change > Decimal::ZERO {
        tx_outputs.push(TxOutput::new(
            from_address.clone(),
            pms_change.to_string(),
            None,
        ));
    }

    // ════════════════════════════════════════════════════════════════════
    // 7) Build transaction + sign
    // ════════════════════════════════════════════════════════════════════
    let unsigned_tx = Transaction {
        inputs: tx_inputs,
        outputs: tx_outputs,
        fee: fee_dec.to_string(),
        unlocks: vec![],
    };

    let tx_hash = match unsigned_tx.signing_message(&state.settings.network.network_id) {
        Ok(h) => h,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("tx hash failed: {e}") })),
            );
        }
    };

    let signature_b64 = match sender_wallet.sign(&tx_hash) {
        Ok(s) => s,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("signing failed: {e:?}") })),
            );
        }
    };

    let signed_tx = Transaction {
        unlocks: tx_helpers::replicate_unlocks(
            &sender_wallet.public_key_hex,
            &signature_b64,
            unsigned_tx.inputs.len(),
        ),
        ..unsigned_tx
    };

    // ════════════════════════════════════════════════════════════════════
    // 7.b) VALIDATION COMPLÈTE DU PLAINTEXT (audit 2026-06, cause A)
    // ════════════════════════════════════════════════════════════════════
    // Custodial, mais le payload est CHIFFRÉ → `persist_block` saute
    // `validate_transaction_full`. On valide donc le plaintext via la MÊME
    // fonction que le hot-path (gel compliance inputs/outputs, time-locks,
    // autorisation MultiSig/HashLock, dédup d'inputs, conservation) AVANT
    // chiffrement. Crucial : un émetteur GELÉ ne doit pas pouvoir dépenser via
    // cet endpoint (sinon bypass compliance).
    if let Err(e) = state
        .srv
        .adapter_arc()
        .validate_txutxo_full(&signed_tx, pms_utils::ts_ms())
        .await
    {
        tracing::warn!("wallet_send_simple: plaintext validation rejected: {e}");
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "transaction validation failed" })),
        );
    }

    // ════════════════════════════════════════════════════════════════════
    // 8) Encrypt payload
    // ════════════════════════════════════════════════════════════════════
    let mut recipients_xpk = vec![sender_wallet.x25519_pub_hex.clone()];

    // Auto-add the X25519 key of every coordinator fee recipient (shard, admin,
    // OR treasury) so it can decrypt its fee UTXO. Uses the SAME shared predicate
    // as the fee output selection (`fee_recipient_addresses`) — sinon, sous
    // sharding, le frais part vers une adresse de shard absente d'admin et sa clé
    // n'est jamais ajoutée (UTXO de frais indéchiffrable). Cohérent avec
    // `wallet_send_tx`.
    let fee_recipients = state.fee_recipient_addresses();
    for out in &signed_tx.outputs {
        if fee_recipients.contains(&out.address.to_ascii_lowercase()) {
            if let Ok((_h20, xpk)) = pms_wallet::decode_address(&out.address) {
                if !recipients_xpk.contains(&xpk) {
                    recipients_xpk.push(xpk);
                }
            }
        }
    }

    // Add destination X25519 key
    if let Ok((_h20, xpk)) = pms_wallet::decode_address(&req.to) {
        if !recipients_xpk.contains(&xpk) {
            recipients_xpk.push(xpk);
        }
    }

    // Add transfer fee beneficiary X25519 keys
    for fee_result in &transfer_fees {
        if let Ok((_h20, xpk)) = pms_wallet::decode_address(&fee_result.beneficiary_address) {
            if !recipients_xpk.contains(&xpk) {
                recipients_xpk.push(xpk);
            }
        }
    }

    let plain = PlainPayload::TxUtxo(signed_tx.clone());
    let enc = match EncryptedPayload::encrypt_for_plain(&plain, &recipients_xpk) {
        Ok(e) => e,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("encrypt failed: {e}") })),
            );
        }
    };
    let payload = Some(PayloadEnvelope::Encrypted(enc));

    // ════════════════════════════════════════════════════════════════════
    // 9) Get parents
    // ════════════════════════════════════════════════════════════════════
    let parents = match tx_helpers::get_block_parents(&state.store, settings).await {
        Ok(p) => p,
        Err(e) => {
            return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({ "error": e })));
        }
    };

    // ════════════════════════════════════════════════════════════════════
    // 10) Forge block + PoW + sign
    // ════════════════════════════════════════════════════════════════════
    let wb = match tx_helpers::forge_and_sign_block(
        payload,
        parents,
        &adapter,
        &state.node_wallet,
        settings,
        None,
    )
    .await
    {
        Ok(wb) => wb,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e })),
            );
        }
    };

    // ════════════════════════════════════════════════════════════════════
    // 11) Persist + UTXO delta + broadcast + reward
    // ════════════════════════════════════════════════════════════════════
    // Resolve sender BEFORE the persist call — once the delta is applied
    // atomically inside `persist_block_with_delta`, `get_utxo` on the
    // inputs returns `None` because they've been consumed (H1).
    let sender_addr = if let pms_types_payload::PlainPayload::TxUtxo(ref tx) = plain {
        if let Some(first_input) = tx.inputs.first() {
            state
                .srv
                .adapter_arc()
                .get_utxo(&first_input.out)
                .await
                .map(|u| u.address)
        } else {
            None
        }
    } else {
        None
    };

    match tx_helpers::persist_and_broadcast_with_delta(
        &state,
        &wb,
        &signed_tx.inputs,
        &signed_tx.outputs,
        sponsor_charge,
    )
    .await
    {
        Ok(PutResult::Inserted) => {
            // Index activity for encrypted payload (both untyped + typed + precomputed items).
            {
                let mut addrs = pms_storage::helpers::extract_involved_addresses(&plain);
                let mut typed = pms_storage::helpers::extract_involved_with_category(&plain);
                // Add sender to indexed addresses if not already present
                if let Some(ref sa) = sender_addr {
                    if !addrs.contains(sa) {
                        addrs.push(sa.clone());
                        typed.push((sa.clone(), pms_storage::helpers::ActivityCategory::Transfer));
                    }
                }
                let precomputed = pms_storage::helpers::precompute_all_items(
                    &plain,
                    &addrs,
                    sender_addr.as_deref(),
                );
                if let Err(e) = state.store.write_addr_activity_entries_with_categories(
                    &wb.id,
                    &addrs,
                    &typed,
                    Some(&precomputed),
                ) {
                    tracing::warn!("addr_activity index for encrypted block: {e}");
                }
            }

            // Accumulate fee in pool for periodic consolidated distribution
            tx_helpers::accumulate_tx_fee(&state, fee_dec).await;

            (
                StatusCode::CREATED,
                Json(json!(SendSimpleResponse {
                    block_id: wb.id,
                    fee: fee_dec.to_string(),
                    transfer_fee: total_transfer_fee.to_string(),
                })),
            )
        }
        Ok(PutResult::AlreadyExists) => (
            StatusCode::CONFLICT,
            Json(json!({ "error": "block already exists" })),
        ),
        Ok(PutResult::Rejected(reason)) => match crate::api_error::ApiError::from_consensus_rejection(&reason) {
            Some(e) => e.into_json_reply(),
            None => (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("rejected: {reason}") })),
            ),
        },
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e })),
        ),
    }
}
