use crate::api::AppState;
use crate::api_error::ApiError;
use crate::api_fn::tx_helpers;
use axum::Json;
use axum::extract::State;
use axum::response::IntoResponse;
use http::StatusCode;
use pms_contracts::engine::evaluate_transfer;
use pms_storage::PutResult;
use pms_types::{Transaction, TxInput, TxOutput};
use pms_types_payload::{EncryptedPayload, PayloadEnvelope, PlainPayload};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;
// use sha2::{Digest, Sha256};

#[derive(Debug, Deserialize)]
pub struct WalletSendTxRequest {
    // Transaction déjà signée côté wallet (unlocks remplis)
    pub tx: Transaction,
    // X25519 pubkeys hex pour le chiffrement du payload (sender + dest)
    pub recipients_xpk: Vec<String>,
}

/// `POST /v1/wallet/tx/send` — a client-signed `TxUtxo`, validated on its
/// plaintext with the hot path's own rules, then encrypted and persisted.
///
/// Every refusal has a stable code (0.38.0 B7b): `2020` fee field, `2050`
/// unbalanced, `3060` frozen, `3080` input spent / unknown / duplicated, `3081`
/// time-locked input, `3082` recipient not an acceptor, `3083` fee below the
/// minimum, `3084` other rule, `4001` signature / ownership / spend condition,
/// `5040` transfer limit, `9xxx` internal. Public messages are vague; the
/// consensus reason is logged.
pub async fn wallet_send_tx(
    State(state): State<AppState>,
    Json(body): Json<WalletSendTxRequest>,
) -> Result<impl IntoResponse, ApiError> {
    // ============================================================

    // ============================================================
    // 0) Use settings from AppState (configured at startup/test time)
    // ============================================================
    let settings = &*state.settings;

    // ============================================================
    // 1) Parse fee (string -> Decimal) et normalise
    // ============================================================
    let tx = body.tx;

    let fee_dec = Decimal::from_str_exact(&tx.fee).map_err(|_| ApiError::InvalidAmount {
        reason: "tx.fee is not a decimal".into(),
    })?;
    if fee_dec < Decimal::ZERO {
        return Err(ApiError::InvalidAmount {
            reason: "tx.fee must be >= 0".into(),
        });
    }

    // ============================================================
    // 1.b) VALIDATION COMPLÈTE DU PLAINTEXT (audit 2026-06, cause A)
    // ============================================================
    // Ce handler chiffre le payload : le hot path (`persist_block`) ne voit que
    // le ciphertext et SAUTE `validate_transaction_full`. Toute la validation
    // DOIT donc se faire ICI, sur le plaintext, avant chiffrement. On appelle la
    // MÊME fonction que le hot path (`adapter.validate_txutxo_full`), qui couvre :
    //   - appariement input/unlock + signatures ECDSA,
    //   - binding ownership C-1 + autorisation MultiSig/HashLock,
    //   - time-locks des inputs,
    //   - dédup des inputs dupliqués (anti-inflation : `[A,A]` rejeté),
    //   - conservation par-asset,
    //   - gel compliance (inputs + outputs).
    // Source unique → aucune dérive possible entre les deux chemins. Message
    // public volontairement vague (anti-enumeration) ; détail loggé.
    let adapter = state.srv.adapter_arc();
    let input_outputs = adapter
        .validate_txutxo_full(&tx, pms_utils::ts_ms())
        .await
        .map_err(|e| ApiError::from_tx_rejection(&e))?;

    // ============================================================
    // 2) Validation des FRAIS (frais BRÛLÉ à la source : in − out)
    // ============================================================
    // Le frais de gas n'est plus un output vers le coordinateur : c'est
    // `Σ(inputs PMS) − Σ(outputs PMS)`, détruit au niveau de la tx (conservation
    // `out ≤ in`, phase 2a). On vérifie ici qu'il couvre le minimum attendu
    // (anti-spam / revenu). `taxable` = les outputs vers d'autres que le sender
    // (le change retourne au sender et n'est pas taxé).
    let fee_policy = tx_helpers::load_fee_policy(&state.store);
    let sender_address: Option<String> = input_outputs.first().map(|u| u.address.clone());

    // `sender = None` ⇒ aucun output n'est exclu : on somme TOUT le natif des
    // deux côtés pour mesurer le burn réel. Même fonction que l'assiette
    // ci-dessous, donc le filtre « natif » ne peut pas diverger entre les deux.
    let native_in = tx_helpers::native_taxable_amount(&input_outputs, None);
    let native_out = tx_helpers::native_taxable_amount(&tx.outputs, None);
    // ≥ 0 garanti par la conservation (`out ≤ in` pour le PMS natif).
    let burned_fee = native_in - native_out;

    // Assiette NATIVE, change du sender exclu. Le multiplicateur de congestion
    // n'est délibérément PAS appliqué ici — c'est un plancher de validation,
    // cf. le bloc de commentaires de `quote_transfer_fee`.
    let taxable_amount = tx_helpers::native_taxable_amount(&tx.outputs, sender_address.as_deref());
    let expected_fee = tx_helpers::compute_protocol_fee(&fee_policy, taxable_amount);

    if burned_fee < expected_fee {
        return Err(ApiError::InsufficientFee {
            provided: burned_fee.to_string(),
            expected: expected_fee.to_string(),
            taxable: taxable_amount.to_string(),
        });
    }

    // ============================================================
    // 3) Chiffrement — destinataires = base client + toutes les adresses de sortie
    // ============================================================
    // Le frais étant brûlé (aucun output de frais), il n'y a plus de clé
    // coordinateur à ajouter. On ajoute la clé X25519 de CHAQUE adresse de sortie
    // (destinataire, change, bénéficiaire de transfer-fee) pour qu'ils puissent
    // déchiffrer leur UTXO.
    let mut recipients_xpk = body.recipients_xpk.clone();
    for out in &tx.outputs {
        if let Ok((_h20, xpk)) = pms_wallet::decode_address(&out.address) {
            if !recipients_xpk.contains(&xpk) {
                recipients_xpk.push(xpk);
            }
        }
    }

    let plain = PlainPayload::TxUtxo(tx);
    let enc = EncryptedPayload::encrypt_for_plain(&plain, &recipients_xpk).map_err(|e| {
        ApiError::InvalidField {
            field: "recipients_xpk",
            reason: format!("cannot encrypt for these keys: {e}"),
        }
    })?;
    let payload = Some(PayloadEnvelope::Encrypted(enc));

    // ============================================================
    // 4) Parents via store
    // ============================================================
    let parents = tx_helpers::get_block_parents(&state.store, settings)
        .await
        .map_err(|reason| ApiError::StorageError { reason })?;

    // ============================================================
    // 5) Forge bloc + WireBlock + signature
    // ============================================================
    // `adapter` déjà lié plus haut (validation) — on le réutilise.
    let wb = tx_helpers::forge_and_sign_block(
        payload,
        parents,
        &adapter,
        &state.node_wallet,
        settings,
        None,
    )
    .await
    .map_err(|reason| ApiError::Internal { reason })?;

    // ============================================================
    // 6) Persist + UTXO delta + broadcast + reward
    // ============================================================
    // Sender address for activity indexing — réutilise la valeur déjà résolue
    // par `validate_txutxo_full` (premier input). Évite un second `get_utxo`
    // qui, après l'application du delta, renverrait `None` (input consommé) et
    // raterait l'indexation de l'émetteur.
    let sender_addr = sender_address.clone();

    // For encrypted TxUtxo payloads we hand the plaintext delta to the
    // adapter so it's applied in the same critical section as the block
    // insert (audit finding H1). For non-TxUtxo encrypted payloads
    // (e.g. `LedgerOwnershipTransfer`) there's no UTXO delta to apply,
    // so we fall back to the delta-less path.
    let persist_result = if let PlainPayload::TxUtxo(ref tx) = plain {
        // `None` : sur ce chemin le client bâtit et signe sa transaction, donc
        // il brûle son propre PMS. La sponsorisation d'une tx client-signée
        // exigerait qu'il connaisse d'avance le verdict de payeur — cf.
        // `pms-spec-gas-sponsorship.md` §13.
        tx_helpers::persist_and_broadcast_with_delta(&state, &wb, &tx.inputs, &tx.outputs, None)
            .await
    } else {
        tx_helpers::persist_and_broadcast(&state, &wb).await
    };

    match persist_result {
        Ok(PutResult::Inserted) => {
            // Index activity for encrypted payload (both untyped + typed).
            // Plain payloads are indexed automatically in append_block_atomic_with_utxo,
            // but encrypted payloads need explicit indexing since the coordinator
            // knows the plain payload before encryption.
            {
                let mut addrs = pms_storage::helpers::extract_involved_addresses(&plain);
                let mut typed = pms_storage::helpers::extract_involved_with_category(&plain);
                // Add sender to indexed addresses (extract_involved_addresses only
                // returns output addresses for TxUtxo, but the sender may have no
                // change output and would be missed).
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

            // Accumulate the ACTUAL burned fee (`in − out`), NOT the client-
            // declared `tx.fee`. The distributor re-mints the pool to nodes, so
            // crediting more than was burned would over-mint (inflation) if a
            // client over-declares `tx.fee` above the real burn. Crediting the
            // real burn keeps `Σ minted == Σ burned` → net-zero (audit rang 2c).
            tx_helpers::accumulate_tx_fee(&state, burned_fee).await;

            Ok((
                StatusCode::CREATED,
                Json(json!({ "id": wb.id, "status": "inserted" })),
            ))
        }
        Ok(PutResult::AlreadyExists) => Err(ApiError::AlreadyExists {
            kind: "block",
            id: wb.id,
        }),
        // Refused by `persist_block` after the plaintext checks passed: the
        // commit-point claim of an input (a concurrent spend), a transfer limit…
        Ok(PutResult::Rejected(reason)) => Err(ApiError::from_consensus_rejection(&reason)
            .unwrap_or(ApiError::TransactionRejected { reason })),
        Err(reason) => Err(ApiError::StorageError { reason }),
    }
}

// ════════════════════════════════════════════════════════════════════════════
// POST /v1/tx/prepare - Prépare une transaction non-signée pour le client
// ════════════════════════════════════════════════════════════════════════════

/// Requête pour préparer une transaction.
/// Le client fournit les adresses et le montant, le serveur construit la TX.
#[derive(Debug, Deserialize)]
pub struct PrepareTxRequest {
    /// Adresse Bech32 de l'expéditeur
    pub from: String,
    /// Adresse Bech32 du destinataire
    pub to: String,
    /// Montant à envoyer (string décimale, ex: "100.5")
    pub amount: String,
    /// Asset ID (None = PMS natif, Some("edenite") = token custom)
    #[serde(default)]
    pub asset_id: Option<String>,
}

/// Détail d'un UTXO sélectionné comme input
#[derive(Debug, Serialize)]
pub struct UtxoDetail {
    pub txid: String,
    pub index: u32,
    pub amount: String,
}

/// Réponse contenant la transaction non-signée prête à être signée par le client.
#[derive(Debug, Serialize)]
pub struct PrepareTxResponse {
    /// Transaction non-signée (unlocks vides, à remplir par le client)
    pub unsigned_tx: Transaction,
    /// Hash SHA256 du message à signer (hex)
    /// Le client doit signer ce hash avec sa clé privée ECDSA
    pub tx_hash: String,
    /// Frais de gas PMS calculés (string décimale)
    pub fee: String,
    /// Frais de transfert smart contract (string décimale, dans le même asset que le transfert).
    /// `"0"` si aucun contrat de transfert n'est actif sur ce ledger.
    pub transfer_fee: String,
    /// Détail des UTXOs sélectionnés comme inputs
    pub inputs_detail: Vec<UtxoDetail>,
}

/// POST /v1/tx/prepare
///
/// Prépare une transaction de transfert wallet-à-wallet.
/// Le serveur sélectionne les UTXOs, calcule les frais, et construit la TX.
/// Le client reçoit la TX non-signée et le hash à signer.
///
/// # Flow complet
/// 1. Client appelle POST /v1/tx/prepare avec {from, to, amount}
/// 2. Serveur retourne {unsigned_tx, tx_hash, fee}
/// 3. Client signe `tx_hash` avec sa clé privée ECDSA
/// 4. Client remplit `unsigned_tx.unlocks` avec sa signature
/// 5. Client appelle POST /wallet/tx/send avec la TX signée
///
/// Refusals carry stable codes (0.38.0 B7b): `2010` recipient, `2020` amount,
/// `3001` insufficient balance — **vague**: the balance of `from`, which any
/// caller may name, is never returned — `3060` frozen, `9999` internal.
pub async fn prepare_tx(
    State(state): State<AppState>,
    Json(req): Json<PrepareTxRequest>,
) -> Result<impl IntoResponse, ApiError> {
    // ════════════════════════════════════════════════════════════════════════
    // 1) Parse et validation du montant demandé
    // ════════════════════════════════════════════════════════════════════════
    let amount_dec = match Decimal::from_str_exact(&req.amount) {
        Ok(d) if d > Decimal::ZERO => d,
        Ok(_) => {
            return Err(ApiError::InvalidAmount {
                reason: "amount must be > 0".into(),
            });
        }
        Err(_) => {
            return Err(ApiError::InvalidAmount {
                reason: "invalid amount decimal format".into(),
            });
        }
    };

    // Fail-fast : destinataire valide (sinon output construit vers un piège).
    crate::api_fn::recipient::validate_recipient_address(&req.to)?;

    // ════════════════════════════════════════════════════════════════════════
    // 2) Charger la policy de frais depuis la config runtime
    // ════════════════════════════════════════════════════════════════════════
    let fee_dec = tx_helpers::quote_transfer_fee(
        &state.store,
        &state.tps_tracker,
        req.asset_id.as_deref(),
        amount_dec,
    );

    // ════════════════════════════════════════════════════════════════════════
    // 2.a) Évaluer les contrats de frais de transfert (smart contract fees)
    // ════════════════════════════════════════════════════════════════════════
    let transfer_fees = evaluate_transfer(
        state.contract_store.as_ref(),
        &state.ledger_id,
        req.asset_id.as_deref(),
        amount_dec,
    );
    let total_transfer_fee: Decimal = transfer_fees.iter().map(|f| f.fee_amount).sum();

    // For PMS native: total_needed = amount + fee + transfer_fee
    // For custom tokens: total_needed = amount + transfer_fee (PMS gas fee is separate)
    let total_needed = if req.asset_id.is_some() {
        amount_dec + total_transfer_fee
    } else {
        amount_dec + fee_dec + total_transfer_fee
    };

    // ════════════════════════════════════════════════════════════════════════
    // 2.b) Compliance: check frozen addresses
    // ════════════════════════════════════════════════════════════════════════
    for address in [&req.from, &req.to] {
        if state.store.is_frozen(address).unwrap_or(false) {
            return Err(ApiError::AddressFrozen(address.clone()));
        }
    }
    // The coin-selection reason names the balance: internal detail only.
    let insufficient = |asset_id: &Option<String>, requested: Decimal, detail: String| {
        ApiError::InsufficientBalance {
            addr: req.from.clone(),
            asset_id: asset_id.clone(),
            requested: requested.to_string(),
            available: detail,
        }
    };

    // ════════════════════════════════════════════════════════════════════════
    // 3) Récupérer les UTXOs + Coin Selection
    // ════════════════════════════════════════════════════════════════════════
    let adapter = state.srv.adapter_arc();

    let (selected_inputs, selected_sum) =
        tx_helpers::select_utxos(&adapter, &req.from, total_needed, &req.asset_id)
            .await
            .map_err(|e| insufficient(&req.asset_id, total_needed, e))?;

    // ════════════════════════════════════════════════════════════════════════
    // 5) Construire les inputs (TxInput)
    // ════════════════════════════════════════════════════════════════════════
    let mut tx_inputs: Vec<TxInput> = selected_inputs
        .iter()
        .map(|(output_id, _, _)| TxInput {
            out: output_id.clone(),
        })
        .collect();

    let mut inputs_detail: Vec<UtxoDetail> = selected_inputs
        .iter()
        .map(|(output_id, _, amt)| UtxoDetail {
            txid: output_id.txid.clone(),
            index: output_id.index,
            amount: amt.to_string(),
        })
        .collect();

    // 5b) For custom token transfers, also select PMS UTXOs for fee payment
    let mut pms_change = Decimal::ZERO;
    if req.asset_id.is_some() && fee_dec > Decimal::ZERO {
        let (pms_selected, pms_sum) = tx_helpers::select_utxos(&adapter, &req.from, fee_dec, &None)
            .await
            .map_err(|e| insufficient(&None, fee_dec, format!("PMS for the fee: {e}")))?;
        for (output_id, _, amt) in &pms_selected {
            tx_inputs.push(TxInput {
                out: output_id.clone(),
            });
            inputs_detail.push(UtxoDetail {
                txid: output_id.txid.clone(),
                index: output_id.index,
                amount: amt.to_string(),
            });
        }
        pms_change = pms_sum - fee_dec;
    }

    // ════════════════════════════════════════════════════════════════════════
    // 6) Construire les outputs (modèle frais-brûlé-à-la-source, phase 2b)
    //    - Output 1: destination (to, amount, asset_id)
    //    - Outputs transfer-fee (smart contract) — même asset que le transfert
    //    - Output: change vers sender (from, change, asset_id) [si > 0]
    //    - Output: PMS change vers sender [si custom token + PMS change > 0]
    //    PAS d'output de frais de gas : le frais (`fee_dec`) est BRÛLÉ à la
    //    source (`Σ inputs PMS − Σ outputs PMS`), déjà soustrait du `change`
    //    ci-dessous. Le validateur (conservation `out ≤ in`) et `wallet_send_tx`
    //    (frais implicite ≥ minimum) l'enforcent.
    // ════════════════════════════════════════════════════════════════════════
    let mut tx_outputs: Vec<TxOutput> = Vec::new();

    // Output destination
    tx_outputs.push(TxOutput::new(
        req.to.clone(),
        amount_dec.to_string(),
        req.asset_id.clone(),
    ));

    // Outputs frais de transfert (smart contract) — même asset que le transfert
    for fee_result in &transfer_fees {
        tx_outputs.push(TxOutput::new(
            fee_result.beneficiary_address.clone(),
            fee_result.fee_amount.to_string(),
            req.asset_id.clone(),
        ));
    }

    // Change (retour vers l'expéditeur) — same asset as the transfer.
    // `total_needed` inclut déjà `fee_dec` (pour le PMS natif), donc le change
    // est minoré du frais → `in − out = fee` (brûlé).
    let change = selected_sum - total_needed;
    if change > Decimal::ZERO {
        tx_outputs.push(TxOutput::new(
            req.from.clone(),
            change.to_string(),
            req.asset_id.clone(),
        ));
    }

    // PMS change (only for custom token transfers where we also spent PMS for fees).
    // `pms_change = pms_sum − fee_dec` : le frais PMS est brûlé (pas d'output).
    if pms_change > Decimal::ZERO {
        tx_outputs.push(TxOutput::new(
            req.from.clone(),
            pms_change.to_string(),
            None,
        ));
    }

    // ════════════════════════════════════════════════════════════════════════
    // 7) Construire la Transaction non-signée
    //    unlocks est vide - le client doit le remplir après avoir signé
    // ════════════════════════════════════════════════════════════════════════
    let unsigned_tx = Transaction {
        inputs: tx_inputs,
        outputs: tx_outputs,
        fee: fee_dec.to_string(),
        unlocks: vec![], // À remplir par le client
    };

    // ════════════════════════════════════════════════════════════════════════
    // 8) Calculer le hash à signer
    //    Le client signera ce hash avec sa clé privée ECDSA
    // ════════════════════════════════════════════════════════════════════════
    let tx_hash = unsigned_tx
        .signing_message(&state.settings.network.network_id)
        .map_err(|e| ApiError::Internal {
            reason: format!("failed to compute tx hash: {e}"),
        })?;

    // ════════════════════════════════════════════════════════════════════════
    // 9) Retourner la réponse
    // ════════════════════════════════════════════════════════════════════════
    Ok((
        StatusCode::OK,
        Json(json!(PrepareTxResponse {
            unsigned_tx,
            tx_hash,
            fee: fee_dec.to_string(),
            transfer_fee: total_transfer_fee.to_string(),
            inputs_detail,
        })),
    ))
}
