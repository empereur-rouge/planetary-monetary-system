use crate::api::AppState;
use anyhow::Result;
use pms_economics::fee_burn::calculate_fee_burn;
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
use serde::{Deserialize, Serialize};

/// Decimal → f64 for Prometheus counters. The fee-distribution counters
/// are observed for trends (rate, magnitude), not equality, so the
/// well-known precision loss past ~15 significant digits is acceptable.
fn decimal_to_metric_f64(d: Decimal) -> f64 {
    d.to_string().parse::<f64>().unwrap_or(0.0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DistributeFeesResult {
    pub success: bool,
    pub reward_block_id: Option<String>,
    pub total_distributed: String,
    pub num_recipients: usize,
}

/// Executes the distribution of accumulated fees and refunds from the pool.
/// Creates a Mint block containing UTXOs for the recipients.
pub async fn perform_fee_distribution(
    state: &AppState,
    parent_id: Option<String>,
) -> Result<DistributeFeesResult> {
    let settings = &state.settings;
    let node_wallet = &state.node_wallet;

    // Only Coordinator can distribute
    let is_coordinator = state.is_coordinator();

    if !is_coordinator {
        // Not authorized, but we return success=false instead of logging error essentially
        return Ok(DistributeFeesResult {
            success: false,
            reward_block_id: None,
            total_distributed: "0".to_string(),
            num_recipients: 0,
        });
    }

    // 0. RESOLVE PARENT
    let parent_id = match parent_id {
        Some(id) if !id.is_empty() => id,
        _ => {
            // Fetch current tip from DAG
            match state.srv.adapter_arc().top_tips(1).await {
                Ok(tips) if !tips.is_empty() => tips[0].clone(),
                Ok(_empty) => {
                    let pool_total = state.fee_pool.read().await.total_fees;
                    tracing::error!(
                        pool_total = %pool_total,
                        "Fee distribution BLOCKED: top_tips() returned empty. \
                         DAG may have been over-pruned. Fees are accumulating."
                    );
                    return Ok(DistributeFeesResult {
                        success: false,
                        reward_block_id: None,
                        total_distributed: "0".to_string(),
                        num_recipients: 0,
                    });
                }
                Err(e) => {
                    tracing::error!(
                        error = %e,
                        "Fee distribution BLOCKED: top_tips() returned error"
                    );
                    return Ok(DistributeFeesResult {
                        success: false,
                        reward_block_id: None,
                        total_distributed: "0".to_string(),
                        num_recipients: 0,
                    });
                }
            }
        }
    };

    // 1. ATOMIC SWAP: replace pool with fresh instance, work on the snapshot.
    //    This eliminates the race condition where fees accumulated between
    //    snapshot and reset were permanently lost. Single write lock (~1us).
    let snapshot = {
        let mut pool = state.fee_pool.write().await;
        if !pool.has_fees() {
            return Ok(DistributeFeesResult {
                success: true, // "Success" because nothing to do
                reward_block_id: None,
                total_distributed: "0".to_string(),
                num_recipients: 0,
            });
        }
        std::mem::replace(&mut *pool, crate::fee_pool::FeePool::new())
    };
    // Pool is now fresh -- new fees from concurrent TX go into the new pool.
    // We work exclusively on the snapshot below.
    let total_node_fees = snapshot.total_fees;
    let shares = snapshot.calculate_shares();
    let burn_refunds = snapshot.get_burn_refunds();
    let _total_burn_refunds = snapshot.total_burn_refunds();

    // 1b. FEE BURN -- remove burned portion from distributable fees
    let burn_rate_bps =
        crate::api_fn::tx_helpers::load_burn_rate_bps(&state.store, Some(&state.effective_fees));
    let burn_result = calculate_fee_burn(total_node_fees, burn_rate_bps);
    let fee_burned = burn_result.burned;
    let total_node_fees = burn_result.distributable; // shadow with distributable amount

    if fee_burned > Decimal::ZERO {
        tracing::info!(
            "🔥 Fee burn: {} PMS burned ({}bps), {} PMS distributable",
            fee_burned,
            burn_rate_bps,
            total_node_fees
        );
        // Track cumulative burn in RocksDB
        if let Err(e) = state.store.increment_total_burned(fee_burned) {
            tracing::error!("Failed to persist total_burned: {}", e);
        }
    }

    // 2. BUILD OUTPUTS
    let coordinator_x25519 = state.node_wallet.x25519_pub_hex().to_string();
    let mut all_outputs: Vec<TxOutput> = Vec::new();
    let mut total_distributed = Decimal::ZERO;

    // 2a. BURN REFUNDS (multi-asset: PMS native + custom tokens like Edenite)
    for (wallet_address, asset_id, amount) in &burn_refunds {
        if *amount <= Decimal::ZERO {
            continue;
        }
        all_outputs.push(TxOutput::new(
            wallet_address.clone(),
            amount.to_string(),
            asset_id.clone(),
        ));
        // Only count PMS-native refunds towards total_distributed (for stats)
        if asset_id.is_none() {
            total_distributed += *amount;
        }
        crate::metrics::FEES_DISTRIBUTED
            .with_label_values(&[state.ledger_id.as_str(), "burn_refund"])
            .inc_by(decimal_to_metric_f64(*amount));
        let asset_label = asset_id.as_deref().unwrap_or("PMS");
        tracing::info!(
            "💰 Burn refund output: {} -> {} {}",
            &wallet_address[..20.min(wallet_address.len())],
            amount,
            asset_label,
        );
    }

    // 2b. TREASURY TAX (First cut)
    let treasury_percent = Decimal::from(settings.fees.treasury_fee_percent);
    let mut node_pool_amount = total_node_fees;

    if treasury_percent > Decimal::ZERO && total_node_fees > Decimal::ZERO {
        let treasury_cut = (total_node_fees * treasury_percent / Decimal::from(100)).round_dp(8);
        if treasury_cut > Decimal::ZERO {
            // Get treasury wallets: prefer loaded file, fallback to config
            let treasury_wallets = if !state.treasury_wallets.is_empty() {
                &state.treasury_wallets.list
            } else {
                &settings.fees.treasury_addresses
            };

            if let Some(target) = treasury_wallets.first() {
                all_outputs.push(TxOutput::new(
                    target.clone(),
                    treasury_cut.to_string(),
                    None,
                ));
                total_distributed += treasury_cut;
                node_pool_amount -= treasury_cut;
                crate::metrics::FEES_DISTRIBUTED
                    .with_label_values(&[state.ledger_id.as_str(), "treasury"])
                    .inc_by(decimal_to_metric_f64(treasury_cut));
                tracing::info!(
                    "🏛️ Treasury Tax ({}%): {} PMS -> {}",
                    settings.fees.treasury_fee_percent,
                    treasury_cut,
                    &target[..20.min(target.len())]
                );
            } else {
                // Safety: the cut stays in `node_pool_amount` (we skip the
                // subtraction above). Funds are NOT lost, but the operator
                // has misconfigured the node — log at `error!` so this shows
                // up in standard alerting instead of getting buried in warnings.
                // See `validate_treasury_config` (called at boot) for the same
                // check surfaced earlier.
                tracing::error!(
                    target = "pms_fees",
                    treasury_fee_percent = settings.fees.treasury_fee_percent,
                    cut = %treasury_cut,
                    "treasury_fee_percent > 0 but no treasury addresses configured — \
                     cut redirected to the node pool. Fix [fees].treasury_addresses \
                     or set treasury_fee_percent = 0."
                );
            }
        }
    }

    // 2c. NODE FEES (Remaining amount distributed by share)
    if node_pool_amount > Decimal::ZERO {
        let registry = state.node_registry.read().await;
        let nodes = registry.get_active_nodes();

        // Authoritative payout addresses — derived from data WE control, never
        // from the mutable / unauthenticated / TTL-expiring `node_registry`.
        // `perform_fee_distribution` is coordinator-only, so:
        //   • a share for OUR pk is the coordinator's block-producer reward
        //     (`main` + null-owner custom ledgers accrue to us — see
        //     `accumulate_tx_fee`); resolve it to our own wallet.
        //   • a share for the CURRENT custom ledger's owner is resolved from
        //     the durable ledger definition (owner_pubkey + owner_x25519).
        // Both are looked up BEFORE the registry, so:
        //   (a) neither can be hijacked via `POST /v1/register` — an
        //       unauthenticated endpoint that overwrites registry
        //       wallet_addresses; and
        //   (b) neither silently diverts to the treasury when the
        //       heartbeat-less registry entry ages out (24h TTL).
        // Only genuinely-unknown pks (future remote peer nodes) fall through to
        // the registry, for which TTL / peer-discovery semantics are correct.
        // See CHANGELOG 0.30.0.
        let self_pk = node_wallet.encoded_public_key();
        let self_hrp = settings.address.hrp.as_str();

        // The current custom ledger's owner as (owner_pk, derived_payout_addr).
        // `None` for `main` or an admin-owned (null-owner) ledger.
        let ledger_owner_payout: Option<(String, String)> = if state.ledger_id != "main" {
            state
                .ledger_mgr
                .as_ref()
                .and_then(|mgr| mgr.get(&state.ledger_id))
                .and_then(
                    |inst| match (&inst.def.owner_pubkey, &inst.def.owner_x25519_pubkey) {
                        (Some(opk), Some(oxpk)) => {
                            match crate::api::serve::derive_address_from_keys(opk, oxpk, self_hrp) {
                                Ok(addr) => Some((opk.clone(), addr)),
                                Err(e) => {
                                    tracing::error!(
                                        ledger = %state.ledger_id,
                                        "cannot derive ledger owner payout address: {e}"
                                    );
                                    None
                                }
                            }
                        }
                        _ => None,
                    },
                )
        } else {
            None
        };

        for (node_pk, share_pct, _original_share_amount) in &shares {
            // Recalculate share amount based on remaining pool
            let share_amount = (node_pool_amount * *share_pct).round_dp(8);

            if share_amount <= Decimal::ZERO {
                continue;
            }

            // 1) Authoritative identities (coordinator, current ledger owner),
            //    resolved from our own keys / the ledger definition — NOT the
            //    registry. Per-address UTXO growth stays bounded by the periodic
            //    consolidation task (fees are batched into one Reward block per
            //    distribution interval).
            let mut target_address: Option<String> = if *node_pk == self_pk {
                Some(node_wallet.get_address(self_hrp))
            } else {
                ledger_owner_payout
                    .as_ref()
                    .filter(|(owner_pk, _)| owner_pk == node_pk)
                    .map(|(_, addr)| addr.clone())
            };

            // 2) Genuinely-unknown pk (future remote peer) → registry lookup.
            if target_address.is_none() {
                match nodes.iter().find(|n| &n.node_pk == node_pk) {
                    Some(node) => {
                        target_address = node.wallet_address.clone();
                        if target_address.is_none() {
                            tracing::warn!(
                                "⚠️ Node {} has no registered wallet address!",
                                &node_pk[..10.min(node_pk.len())]
                            );
                        }
                    }
                    None => {
                        tracing::warn!(
                            "⚠️ Node {} not found in registry (no authoritative address)!",
                            &node_pk[..10.min(node_pk.len())]
                        );
                    }
                }
            }

            // 3) If no target address found (peer missing or no wallet), fallback to Treasury
            if target_address.is_none() {
                // Determine fallback treasury address (same logic as tax)
                let fallback = if !state.treasury_wallets.is_empty() {
                    state.treasury_wallets.list.first().cloned()
                } else {
                    settings.fees.treasury_addresses.first().cloned()
                };

                if let Some(addr) = fallback {
                    tracing::warn!(
                        "⚠️ Redirecting {} PMS for node {} to Treasury (fallback)",
                        share_amount,
                        &node_pk[..10]
                    );
                    target_address = Some(addr);
                }
            }

            if let Some(addr) = target_address {
                all_outputs.push(TxOutput::new(addr.clone(), share_amount.to_string(), None));
                total_distributed += share_amount;
                crate::metrics::FEES_DISTRIBUTED
                    .with_label_values(&[state.ledger_id.as_str(), "node"])
                    .inc_by(decimal_to_metric_f64(share_amount));
                tracing::info!(
                    "👷 Node Reward: {} PMS -> {} (Node: {})",
                    share_amount,
                    &addr[..20.min(addr.len())],
                    &node_pk[..10]
                );
            } else {
                tracing::error!(
                    "❌ FAILED to distribute {} PMS for Node {}: No wallet & No Treasury fallback!",
                    share_amount,
                    &node_pk[..10]
                );
            }
        }
    }

    // 2b. PROFIL `closed_loop` (0.35.0 A3) — le consensus n'accepte un
    // recyclage que dans la place laissée sous le plafond de supply (les frais
    // détruits depuis l'entrée en boucle). Des frais collectés AVANT l'entrée
    // n'y tiennent pas : on recycle ce qui tient et le reste demeure brûlé
    // (déflation ponctuelle), au lieu de forger un bloc refusé à chaque cycle.
    if let Some(room) = closed_loop_recycle_room(state).await {
        let dropped = cap_native_outputs(&mut all_outputs, room);
        if dropped > Decimal::ZERO {
            total_distributed -= dropped;
            tracing::warn!(
                target = "fee_distribution",
                dropped = %dropped,
                room = %room,
                "closed_loop: pending fees exceed the recycle room — the excess stays burned"
            );
        }
    }

    if all_outputs.is_empty() {
        return Ok(DistributeFeesResult {
            success: true,
            reward_block_id: None,
            total_distributed: "0".to_string(),
            num_recipients: 0,
        });
    }

    let num_recipients = all_outputs.len();

    // 3. CREATE MINT BLOCK
    // Recyclage de frais déjà collectés : sous `closed_loop`, le consensus le
    // borne au plafond de supply (il ne peut que rendre ce que les frais ont
    // détruit) sans consommer de budget d'émission.
    let mint_payload = PlainPayload::Mint {
        claim: Some(pms_types::MintClaim::FeeRecycle),
        outputs: all_outputs.clone(),
    };

    let mut reward_block = Block {
        id: String::new(),
        parents: vec![parent_id.clone()],
        payload: Some(PayloadEnvelope::Plain(mint_payload)),
        nonce: 0,
        metadata: Some(pms_types_block::BlockMetadata {
            signer_x25519_hex: Some(coordinator_x25519.clone()),
            description: Some(format!(
                "Fees/Refunds: {} PMS to {} wallets",
                total_distributed, num_recipients
            )),
            ..Default::default()
        }),
        signer_pk: None,
        signature: None,
    };
    reward_block.id = compute_block_id(
        &reward_block.parents,
        &reward_block.payload,
        reward_block.nonce,
    );

    // PoW
    let min_bits = state.srv.adapter_arc().min_pow_leading_zero_bits();
    if min_bits > 0 {
        while !check_pow_leading_zero_bits(&reward_block.id, min_bits) {
            reward_block.nonce += 1;
            reward_block.id = compute_block_id(
                &reward_block.parents,
                &reward_block.payload,
                reward_block.nonce,
            );
        }
    }

    // Build WireBlock
    let reward_payload_json = serde_json::to_string(&reward_block.payload)?;
    let mut reward_wb = WireBlock {
        id: reward_block.id.clone(),
        parents: reward_block.parents.clone(),
        payload_json: Some(reward_payload_json),
        nonce: reward_block.nonce,
        network_id: state.settings.network.network_id.clone(),
        protocol_version: state.settings.network.protocol_version as u16,
        signer_pk_hex: node_wallet.encoded_public_key(),
        signature_hex: String::new(),
        metadata: reward_block.metadata.clone(),
    };

    // Sign
    let reward_msg = canonical_wireblock_message(&reward_wb);
    reward_wb.signature_hex = node_wallet.sign(&reward_msg)?;

    // 4. PERSIST
    match state.srv.adapter_arc().persist_block(&reward_wb).await {
        Ok(PutResult::Inserted) => {
            crate::metrics::BLOCKS_PERSISTED
                .with_label_values(&[&state.ledger_id])
                .inc();
            let _ = state.srv.enqueue_broadcast(reward_wb.id.clone()).await;

            // NOTE: No add_utxo here — PlainPayload::Mint is a plain payload,
            // so persist_block() already constructs the UtxoDelta and applies it
            // via apply_diff(). Calling add_utxo again would double-count supply
            // AND destroy the address index (LRU re-insert evicts existing entry).

            // Pool was already swapped atomically in step 1 -- no reset needed.

            tracing::info!(
                "📦 Automated fees distributed: {} PMS to {} wallets (block: {})",
                total_distributed,
                num_recipients,
                &reward_wb.id[..16]
            );

            Ok(DistributeFeesResult {
                success: true,
                reward_block_id: Some(reward_wb.id),
                total_distributed: total_distributed.to_string(),
                num_recipients,
            })
        }
        Ok(PutResult::AlreadyExists) => {
            // Restore fees -- persist didn't happen, fees would be lost
            {
                let mut pool = state.fee_pool.write().await;
                pool.merge_from(&snapshot);
            }
            anyhow::bail!("Reward block already exists")
        }
        Ok(PutResult::Rejected(r)) => {
            // Restore fees -- persist was rejected, fees would be lost
            {
                let mut pool = state.fee_pool.write().await;
                pool.merge_from(&snapshot);
            }
            anyhow::bail!("Reward block rejected: {}", r)
        }
        Err(e) => {
            // Restore fees -- persist errored, fees would be lost
            {
                let mut pool = state.fee_pool.write().await;
                pool.merge_from(&snapshot);
            }
            anyhow::bail!("Storage error: {}", e)
        }
    }
}

/// Place de recyclage sous le plafond `closed_loop` (`None` hors `closed_loop`).
/// Fail-closed : un état illisible vaut une place nulle.
async fn closed_loop_recycle_room(state: &AppState) -> Option<Decimal> {
    use pms_storage::{ClosedLoopSupplyStorage, ConfigStorage};
    let cfg = state.store.get_runtime_config().ok()?;
    if !cfg.is_closed_loop() {
        return None;
    }
    let (circulating, _) = state.srv.adapter_arc().circulating_supply().await;
    Some(
        state
            .store
            .closed_loop_supply()
            .ok()
            .and_then(|st| st.recycle_room(circulating))
            .unwrap_or(Decimal::ZERO),
    )
}

/// Réduit proportionnellement les sorties **natives** pour que leur somme ne
/// dépasse pas `room` (arrondi à 8 décimales vers le bas, donc jamais au-delà).
/// Les sorties d'actifs custom sont intactes ; une sortie native réduite à 0
/// disparaît. Renvoie le montant natif retiré.
pub(crate) fn cap_native_outputs(outputs: &mut Vec<TxOutput>, room: Decimal) -> Decimal {
    let native_total: Decimal = outputs
        .iter()
        .filter(|o| o.asset_id.is_none())
        .filter_map(|o| Decimal::from_str_exact(&o.amount).ok())
        .sum();
    if native_total <= room {
        return Decimal::ZERO;
    }
    let mut kept = Decimal::ZERO;
    for o in outputs.iter_mut().filter(|o| o.asset_id.is_none()) {
        let amount = Decimal::from_str_exact(&o.amount).unwrap_or(Decimal::ZERO);
        let scaled = (amount * room / native_total)
            .round_dp_with_strategy(8, rust_decimal::RoundingStrategy::ToZero);
        kept += scaled;
        o.amount = scaled.normalize().to_string();
    }
    outputs.retain(|o| {
        o.asset_id.is_some() || Decimal::from_str_exact(&o.amount).is_ok_and(|v| v > Decimal::ZERO)
    });
    native_total - kept
}

#[cfg(test)]
mod closed_loop_cap_tests {
    use super::*;

    fn out(addr: &str, amount: &str, asset: Option<&str>) -> TxOutput {
        TxOutput::new(addr.to_string(), amount.to_string(), asset.map(String::from))
    }

    /// 10 de frais en attente, 4 de place : 2/3 et 1/3 deviennent 2.66666666
    /// et 1.33333333 (somme 3.99999999 ≤ 4), la sortie EDN est intacte.
    #[test]
    fn native_outputs_are_scaled_into_the_room() {
        let mut outs = vec![
            out("coord", "6.66666666", None),
            out("treasury", "3.33333334", None),
            out("player", "5", Some("edenite")),
        ];
        let dropped = cap_native_outputs(&mut outs, Decimal::from(4));
        println!("capped outputs = {outs:?} dropped = {dropped}");
        assert_eq!(outs[0].amount, "2.66666666");
        assert_eq!(outs[1].amount, "1.33333333");
        assert_eq!(outs[2].amount, "5", "custom asset untouched");
        assert_eq!(dropped, Decimal::from_str_exact("6.00000001").unwrap());
    }

    #[test]
    fn zero_room_removes_native_outputs_and_keeps_custom_ones() {
        let mut outs = vec![out("coord", "1", None), out("player", "5", Some("edenite"))];
        let dropped = cap_native_outputs(&mut outs, Decimal::ZERO);
        assert_eq!(dropped, Decimal::ONE);
        assert_eq!(outs.len(), 1);
        assert_eq!(outs[0].asset_id.as_deref(), Some("edenite"));
    }

    #[test]
    fn enough_room_changes_nothing() {
        let mut outs = vec![out("coord", "1", None)];
        assert_eq!(cap_native_outputs(&mut outs, Decimal::from(2)), Decimal::ZERO);
        assert_eq!(outs[0].amount, "1");
    }
}
