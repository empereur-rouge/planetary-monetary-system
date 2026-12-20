use crate::agent::{Agent, AgentContext};
use crate::backoff::{log_throttle, StateBackoff, WARN_THROTTLE_PERIOD};
use crate::comms::types::AgentMessage;
use crate::config::AgentGameConfig;
use crate::error::SimResult;
use crate::metrics::MetricEvent;
use crate::sim_metrics::{
    group_of, SIM_BURN_BATCHES, SIM_CUBES_BURNED, SIM_CUBES_MINTED,
    SIM_TX_FAILED, SIM_TX_SENT,
};
use crate::edenite::{EdeniteClient, claim_is_final, claim_was_already_credited};
use crate::types::{BurnNftBatchSimpleRequest, SendSimpleRequest, WalletInfo};
use rand::Rng;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// Classify a `SimError` into the coarse `reason` bucket exposed in
/// `pms_simulator_tx_failed_total{reason=...}`.
fn classify_error(e: &crate::error::SimError) -> &'static str {
    let s = format!("{:#}", e);
    let s_lower = s.to_lowercase();
    if s_lower.contains("insufficient") || s_lower.contains("balance") {
        "insufficient_funds"
    } else if s_lower.contains("4") && (s_lower.contains("400") || s_lower.contains("422") || s_lower.contains("429") || s_lower.contains("401") || s_lower.contains("403"))
    {
        "http_4xx"
    } else if s_lower.contains("5") && (s_lower.contains("500") || s_lower.contains("502") || s_lower.contains("503"))
    {
        "http_5xx"
    } else if s_lower.contains("network") || s_lower.contains("connect") || s_lower.contains("timeout") || s_lower.contains("dns")
    {
        "network_error"
    } else if s_lower.contains("decode") || s_lower.contains("json") || s_lower.contains("parse") {
        "decode_error"
    } else {
        "other"
    }
}

/// Seuil PMS en-dessous duquel l'agent demande un refuel au coordinator
const LOW_BALANCE_THRESHOLD: f64 = 10.0;
/// Amount the coordinator sends during refuel
const REFUEL_AMOUNT: &str = "50.00";
/// Premier backoff après un refuel raté pour cause d'ÉTAT (coordinator à sec)
const REFUEL_BACKOFF_BASE: Duration = Duration::from_secs(30);
/// Plafond du backoff refuel (double à chaque échec d'état consécutif)
const REFUEL_BACKOFF_CAP: Duration = Duration::from_secs(15 * 60);
/// Les 16 premiers caractères d'un id de bloc, pour les journaux.
fn short_id(id: &str) -> &str {
    &id[..16.min(id.len())]
}

/// Minimum EDN balance to attempt a send
const EDN_SEND_THRESHOLD: f64 = 0.000_000_01;

/// Agent that sends random amounts to random peers — no AI needed.
/// Auto-refuels via coordinator wallet when balance drops below threshold.
///
/// Game loop (when game engine is active, every tick):
///   1. Has cubes → batch burn all, declare the burn to the game service
///      (edenite-pms), which settles the EDN in `GameSettle` batches
///   2. Has EDN, no cubes → send EDN to random peer
///   3. No cubes, no EDN → re-mint cubes
pub struct RandomAgent {
    name: String,
    wallet: WalletInfo,
    inbox: mpsc::Receiver<AgentMessage>,
    cached_balance: f64,
    tick_count: u32,
    min_amount: f64,
    max_amount: f64,
    send_probability: f64,
    /// Number of PMS transactions to send per tick (default: 1).
    /// Increase to multiply PMS throughput without adding more agents.
    sends_per_tick: u32,
    /// Cube token IDs owned by this agent
    cube_ids: Vec<String>,
    /// Per-agent game configuration
    game_config: Option<AgentGameConfig>,
    /// Ticks remaining before reminting is allowed (lets the game service settle the EDN)
    burn_cooldown: u32,
    /// Burns faits sur le moteur mais pas encore déclarés au service de jeu
    /// (bloc, essais) — réessayés au tour suivant tant que l'échec est
    /// transitoire (0.36.0 B1e).
    pending_claims: Vec<(String, u32)>,
    /// Backoff exponentiel sur les refuels ratés pour cause d'ÉTAT
    /// (coordinator à sec) — évite le hot-loop de retries à chaque tick
    refuel_backoff: StateBackoff,
}

impl RandomAgent {
    pub fn new(
        name: String,
        wallet: WalletInfo,
        inbox: mpsc::Receiver<AgentMessage>,
        min_amount: f64,
        max_amount: f64,
        send_probability: f64,
        sends_per_tick: u32,
        game_config: Option<AgentGameConfig>,
    ) -> Self {
        Self {
            name,
            wallet,
            inbox,
            cached_balance: 0.0,
            tick_count: 0,
            min_amount,
            max_amount,
            send_probability,
            sends_per_tick: sends_per_tick.max(1),
            cube_ids: Vec::new(),
            game_config,
            burn_cooldown: 0,
            pending_claims: Vec::new(),
            refuel_backoff: StateBackoff::new(REFUEL_BACKOFF_BASE, REFUEL_BACKOFF_CAP),
        }
    }

    /// Set initial cube IDs (called after funder mints cubes)
    pub fn set_cube_ids(&mut self, ids: Vec<String>) {
        self.cube_ids = ids;
    }

    fn drain_inbox(&mut self) {
        while self.inbox.try_recv().is_ok() {}
    }

    /// Is the game loop enabled for this agent?
    fn game_enabled(&self) -> bool {
        self.game_config.as_ref().map_or(false, |gc| gc.enabled)
    }

    /// Refuel PMS via coordinator wallet (coordinator sends to this agent)
    async fn refuel(&self, ctx: &AgentContext) -> SimResult<()> {
        let coord = ctx.coordinator_wallet.as_ref().ok_or_else(|| {
            crate::error::SimError::Other(anyhow::anyhow!("No coordinator wallet configured for refuel"))
        })?;

        let resp = ctx
            .client
            .send_simple(&SendSimpleRequest {
                private_key_b64: coord.private_key_b64.clone(),
                to: self.wallet.address.clone(),
                amount: REFUEL_AMOUNT.to_string(),
                asset_id: None,
            })
            .await?;
        let block_id = resp.data.block_id.unwrap_or_default();
        tracing::info!(
            "[{}] Refuel: coordinator → {} PMS (block {})",
            self.name,
            REFUEL_AMOUNT,
            &block_id[..16.min(block_id.len())]
        );

        let _ = ctx.metrics_tx.try_send(MetricEvent::AgentFunded {
            agent_name: self.name.clone(),
            amount: REFUEL_AMOUNT.to_string(),
        });

        Ok(())
    }

    /// Déclare le bloc de burn `block_id` au service de jeu. Échec définitif
    /// (déjà déclaré, pas un burn de cubes de cet agent, bloc introuvable
    /// après 3 essais) : abandon ; transitoire : gardé pour le tour suivant.
    async fn claim_burn(&mut self, service: &EdeniteClient, block_id: String, attempts: u32) {
        let group = group_of(&self.name);
        let declared = match service.claim_burn(&self.wallet.address, &block_id).await {
            Ok(r) => {
                tracing::info!(
                    "[{}] burn {} declared: {} cubes credited {} EDN (settled by the game service)",
                    self.name,
                    short_id(&block_id),
                    r.cubes.len(),
                    r.credited
                );
                true
            }
            Err(e) if claim_was_already_credited(&e, attempts) => {
                tracing::info!(
                    "[{}] burn {} already credited by an earlier send whose answer was lost",
                    self.name,
                    short_id(&block_id)
                );
                true
            }
            Err(e) if claim_is_final(&e, attempts) => {
                SIM_TX_FAILED.with_label_values(&[group, "cube_claim", "final"]).inc();
                tracing::warn!("[{}] burn {} not declarable, dropped: {:#}", self.name, block_id, e);
                false
            }
            Err(e) => {
                SIM_TX_FAILED.with_label_values(&[group, "cube_claim", "transient"]).inc();
                tracing::warn!("[{}] burn {} declaration failed (retry {}): {:#}", self.name, block_id, attempts, e);
                self.pending_claims.push((block_id, attempts));
                false
            }
        };
        if declared {
            SIM_TX_SENT.with_label_values(&[group, "cube_claim"]).inc();
        }
    }

    /// Apply optional jitter on the burn cooldown so the fleet doesn't
    /// burn in lockstep. Returns the cooldown to set: `base × (1 + U(-j, +j))`,
    /// rounded to a tick. Falls back to base when jitter is zero or
    /// non-finite. Pinned to at least 1 tick so the game service's
    /// settlement has a chance to land before the next mining wave.
    fn jittered_cooldown(base: u32, jitter_pct: f64) -> u32 {
        if !jitter_pct.is_finite() || jitter_pct <= 0.0 {
            return base;
        }
        let factor = crate::backoff::jitter_factor(jitter_pct);
        let scaled = (base as f64 * factor.max(0.0)).round() as i64;
        scaled.max(1) as u32
    }

    async fn game_tick(&mut self, ctx: &AgentContext) -> SimResult<()> {
        if !self.game_enabled() {
            return Ok(());
        }

        let gc = self.game_config.as_ref().unwrap().clone();

        // Resolve which game ledger this agent plays on. With
        // recommendation #2 (multi-ledger games), `game_index` lets an
        // agent group target a specific entry in `[[simulation.games]]`
        // — different groups pointing at different indices spread the
        // population across N independent game ledgers, exercising
        // every one in parallel.
        let game_engine = match ctx.game_engine_for(gc.game_index) {
            Some(ge) => ge,
            None => return Ok(()),
        };

        // Déclarations de burn en attente (service injoignable au tour précédent).
        if !self.pending_claims.is_empty() {
            let pending = std::mem::take(&mut self.pending_claims);
            for (block_id, attempts) in pending {
                self.claim_burn(&game_engine.service, block_id, attempts + 1).await;
            }
        }

        // Decrement burn cooldown each tick
        if self.burn_cooldown > 0 {
            self.burn_cooldown -= 1;
        }

        // ── PROGRESSIVE MODE GUARD ──
        //
        // When `target_cubes` is set, the agent mines incrementally
        // toward that target instead of bulk-batching. This gives a
        // continuous N cubes/min stream (configurable via
        // `mint_per_tick`) that matches a real EDN-clicker player —
        // mine, mine, mine, … (≈ 1 hour) … burn, repeat.
        //
        // Burn fires only when inventory ≥ target. While accumulating
        // (cubes < target), the legacy Phase 1 (always-burn) is
        // suppressed; instead Phase 0 (below) mints `mint_per_tick`
        // more cubes per tick. Phase 2 (EDN send) and the cooldown
        // logic still apply when cubes==0 post-burn.
        let progressive_target = gc.target_cubes;
        let should_burn = match progressive_target {
            Some(t) => self.cube_ids.len() >= t.max(1),
            None => !self.cube_ids.is_empty(),
        };

        if should_burn {
            // ── Phase 1: brûler les cubes sur le moteur (clé de l'agent), puis
            //    déclarer le bloc au service de jeu, qui crédite les gains et
            //    les règle en EDN par lots (0.36.0 B1e) ──
            let cubes_to_burn: Vec<String> = self.cube_ids.drain(..).collect();
            let count = cubes_to_burn.len();
            match game_engine
                .game_client
                .burn_nft_batch_simple(&BurnNftBatchSimpleRequest {
                    private_key_b64: self.wallet.private_key_b64.clone(),
                    token_ids: cubes_to_burn.clone(),
                })
                .await
            {
                Ok(resp) => {
                    SIM_BURN_BATCHES
                        .with_label_values(&[group_of(&self.name)])
                        .inc();
                    SIM_CUBES_BURNED
                        .with_label_values(&[group_of(&self.name)])
                        .inc_by(count as u64);
                    SIM_TX_SENT
                        .with_label_values(&[group_of(&self.name), "cube_burn"])
                        .inc();
                    // Jitter spreads the next-burn moment across the fleet so
                    // agents don't synchronise on the same tick.
                    self.burn_cooldown = Self::jittered_cooldown(
                        gc.burn_cooldown_ticks,
                        gc.burn_cooldown_jitter_pct,
                    );
                    match resp.block_id {
                        Some(block_id) => {
                            tracing::info!(
                                "[{}] Batch burned {} cubes (block {})",
                                self.name,
                                count,
                                short_id(&block_id)
                            );
                            let _ = ctx.metrics_tx.try_send(MetricEvent::TransactionSent {
                                agent_name: self.name.clone(),
                                block_id: block_id.clone(),
                                amount: format!("{count} cubes burned"),
                                latency: std::time::Duration::from_millis(0),
                            });
                            self.claim_burn(&game_engine.service, block_id, 1).await;
                        }
                        None => tracing::warn!(
                            "[{}] burn of {} cubes accepted without a block id: nothing to declare",
                            self.name,
                            count
                        ),
                    }
                }
                Err(e) => {
                    tracing::warn!(
                        "[{}] Failed to batch burn {} cubes: {:#}",
                        self.name, count, e
                    );
                    SIM_TX_FAILED
                        .with_label_values(&[group_of(&self.name), "cube_burn", "other"])
                        .inc();
                    // State-divergence vs transient (CLAUDE.md, v0.7.22): a
                    // 404 / "already burned" means the cubes are GONE on the
                    // engine side — restoring them would loop forever on
                    // ghost ids. Transient errors keep the cubes for a retry.
                    if e.is_state_error() {
                        tracing::warn!(
                            "[{}] State-divergence detected: dropping {} ghost cube IDs",
                            self.name, count
                        );
                    } else {
                        self.cube_ids = cubes_to_burn;
                    }
                }
            }
        } else {
            // No cubes — check real EDN balance from game ledger UTXOs
            let client = &game_engine.game_client;
            let edenite_asset_id = &game_engine.edenite_asset_id;

            let edn_balance = match client
                .token_balance(&self.wallet.address, &edenite_asset_id)
                .await
            {
                Ok(bal_str) => {
                    let bal = bal_str.parse::<f64>().unwrap_or(0.0);
                    if bal > 0.0 {
                        tracing::info!(
                            "[{}] EDN balance check: {:.10} (threshold: {:.10})",
                            self.name, bal, EDN_SEND_THRESHOLD
                        );
                    }
                    bal
                }
                Err(e) => {
                    tracing::warn!(
                        "[{}] EDN balance query FAILED: {:#} — defaulting to 0",
                        self.name, e
                    );
                    0.0
                }
            };

            if edn_balance >= EDN_SEND_THRESHOLD {
                // ── Phase 2: SEND EDN to random peers (real UTXO transfers) ──
                // Loop edn_sends_per_tick times — same pattern as PMS sends_per_tick.
                // Sequential sends (UTXO chain from same wallet), break on error.
                let edn_sends = gc.edn_sends_per_tick.max(1);
                tracing::info!(
                    "[{}] >>> PHASE 2: Sending EDN ×{} (balance={:.10})",
                    self.name, edn_sends, edn_balance
                );

                let min_frac = gc.edn_send_min_pct / 100.0;
                let max_frac = gc.edn_send_max_pct / 100.0;
                let mut edn_ok: u32 = 0;

                for round in 0..edn_sends {
                    // Re-query balance for accurate UTXO tracking between sends
                    let current_bal = if round == 0 {
                        edn_balance
                    } else {
                        match client
                            .token_balance(&self.wallet.address, &edenite_asset_id)
                            .await
                        {
                            Ok(b) => b.parse::<f64>().unwrap_or(0.0),
                            Err(_) => break,
                        }
                    };
                    if current_bal < EDN_SEND_THRESHOLD {
                        break;
                    }

                    let peers = ctx.peer_registry.read().await;
                    let others: Vec<_> =
                        peers.iter().filter(|p| p.name != self.name).collect();
                    if others.is_empty() {
                        break;
                    }
                    let target = {
                        let mut rng = rand::rng();
                        let idx: usize = rng.random_range(0..others.len());
                        others[idx].clone()
                    };
                    drop(peers);

                    let fraction = {
                        let mut rng = rand::rng();
                        rng.random_range(min_frac..max_frac)
                    };
                    let send_amount = current_bal * fraction;
                    let amount_str = format!("{:.10}", send_amount);

                    match client
                        .send_simple(&SendSimpleRequest {
                            private_key_b64: self.wallet.private_key_b64.clone(),
                            to: target.address.clone(),
                            amount: amount_str.clone(),
                            asset_id: Some(edenite_asset_id.clone()),
                        })
                        .await
                    {
                        Ok(resp) => {
                            let block_id =
                                resp.data.block_id.as_deref().unwrap_or("?");
                            let transfer_fee =
                                resp.data.transfer_fee.as_deref().unwrap_or("0");
                            tracing::info!(
                                "[{}] EDN send {}/{}: {} → {} (bal={:.10}, fee={})",
                                self.name, round + 1, edn_sends,
                                amount_str, target.name, current_bal, transfer_fee
                            );
                            let _ =
                                ctx.metrics_tx.try_send(MetricEvent::TransactionSent {
                                    agent_name: self.name.clone(),
                                    block_id: format!("edn-send:{}", &target.name),
                                    amount: format!("{} EDN", amount_str),
                                    latency: std::time::Duration::from_millis(0),
                                });
                            SIM_TX_SENT
                                .with_label_values(&[
                                    group_of(&self.name),
                                    "edn_send",
                                ])
                                .inc();
                            ctx.comms
                                .send_to(
                                    &target.name,
                                    AgentMessage::TxNotification {
                                        from: self.name.clone(),
                                        to: target.name.clone(),
                                        amount: format!("{} EDN", amount_str),
                                        block_id: block_id.to_string(),
                                    },
                                )
                                .await;
                            edn_ok += 1;
                        }
                        Err(e) => {
                            let reason = classify_error(&e);
                            SIM_TX_FAILED
                                .with_label_values(&[
                                    group_of(&self.name),
                                    "edn_send",
                                    reason,
                                ])
                                .inc();
                            tracing::warn!(
                                "[{}] EDN send {}/{} failed: {:#}",
                                self.name, round + 1, edn_sends, e
                            );
                            break;
                        }
                    }
                }

                if edn_ok > 1 {
                    tracing::info!(
                        "[{}] Phase 2 done: {}/{} EDN sends",
                        self.name, edn_ok, edn_sends
                    );
                }
            } else if self.burn_cooldown == 0 {
                // ── Phase 3: RE-MINT cubes (only if cooldown expired) ──
                // Two modes:
                //   * Progressive (`target_cubes = Some(N)`): mint
                //     `mint_per_tick` cubes — small steady drip toward N.
                //   * Legacy (None): bulk-mint a random batch from
                //     `cubes_remint_min..=cubes_remint_max`.
                let cubes_to_mint = if let Some(target) = progressive_target {
                    let current = self.cube_ids.len();
                    if current >= target.max(1) {
                        // Reached target while EDN was being sent — next
                        // tick will trigger a burn. Skip mint this tick.
                        return Ok(());
                    }
                    gc.mint_per_tick.max(1).min(target - current)
                } else {
                    let mut rng = rand::rng();
                    rng.random_range(gc.cubes_remint_min..=gc.cubes_remint_max)
                };
                tracing::info!(
                    "[{}] cubes={}/{}, EDN {:.10} < threshold → minting {} cubes",
                    self.name,
                    self.cube_ids.len(),
                    progressive_target.map(|t| t as i64).unwrap_or(-1),
                    edn_balance,
                    cubes_to_mint
                );

                // Émission par le service de jeu (tire attributs, rareté, id).
                let (ids, mint_err) =
                    game_engine.mint_cubes(&self.wallet.address, cubes_to_mint).await;
                if let Some(e) = &mint_err {
                    tracing::warn!("[{}] cube mint through the game service: {:#}", self.name, e);
                }
                let ok_count = ids.len();
                self.cube_ids.extend(ids);

                SIM_CUBES_MINTED
                    .with_label_values(&[group_of(&self.name)])
                    .inc_by(ok_count as u64);
                SIM_TX_SENT
                    .with_label_values(&[group_of(&self.name), "cube_mint"])
                    .inc_by(ok_count as u64);
                let failed_mints = cubes_to_mint.saturating_sub(ok_count);
                if failed_mints > 0 {
                    SIM_TX_FAILED
                        .with_label_values(&[
                            group_of(&self.name),
                            "cube_mint",
                            "other",
                        ])
                        .inc_by(failed_mints as u64);
                }
                tracing::info!(
                    "[{}] Mint done: {}/{} cubes",
                    self.name, ok_count, cubes_to_mint
                );
                if ok_count > 0 {
                    ctx.comms
                        .broadcast(
                            &self.name,
                            AgentMessage::Info {
                                from: self.name.clone(),
                                data: serde_json::json!({
                                    "action": "remint",
                                    "cubes_minted": ok_count,
                                }),
                            },
                        )
                        .await;
                }
            } else {
                tracing::debug!(
                    "[{}] Burn cooldown: {} ticks remaining, waiting for the game service to settle",
                    self.name, self.burn_cooldown
                );
            }
        }

        Ok(())
    }
}

#[async_trait::async_trait]
impl Agent for RandomAgent {
    fn name(&self) -> &str {
        &self.name
    }

    fn wallet(&self) -> &WalletInfo {
        &self.wallet
    }

    async fn tick(&mut self, ctx: &AgentContext) -> SimResult<()> {
        self.drain_inbox();
        self.tick_count += 1;

        // Refresh PMS balance every 5 ticks
        if self.tick_count % 5 == 0 {
            let bal_str = ctx
                .client
                .balance(&self.wallet.address)
                .await
                .unwrap_or_else(|_| "0".to_string());

            self.cached_balance = bal_str.parse::<f64>().unwrap_or(0.0);

            let _ = ctx.metrics_tx.try_send(MetricEvent::BalanceUpdate {
                agent_name: self.name.clone(),
                balance: bal_str,
            });

            // Récupération par un canal externe (funder, faucet manuel) :
            // le solde est revenu sans refuel réussi → clore l'épisode.
            if self.cached_balance >= LOW_BALANCE_THRESHOLD && self.refuel_backoff.is_active() {
                let skipped = self.refuel_backoff.reset();
                tracing::info!(
                    "[{}] Balance rétablie ({:.2} PMS) — backoff refuel levé ({} tentatives étouffées)",
                    self.name,
                    self.cached_balance,
                    skipped
                );
            }
        }

        // Auto-refuel PMS quand le solde est trop bas.
        // En backoff (coordinator à sec) : on skippe la tentative ET le reste
        // du tick — même court-circuit que le chemin d'échec, sinon le send
        // loop spammerait des 422 « insufficient balance » à son tour.
        if self.cached_balance < LOW_BALANCE_THRESHOLD {
            if !self.refuel_backoff.should_attempt(Instant::now()) {
                return Ok(());
            }
            tracing::info!(
                "[{}] Balance {:.2} PMS < {:.2}, refueling...",
                self.name,
                self.cached_balance,
                LOW_BALANCE_THRESHOLD
            );
            match self.refuel(ctx).await {
                Ok(()) => {
                    let skipped = self.refuel_backoff.reset();
                    if skipped > 0 {
                        tracing::info!(
                            "[{}] Refuel rétabli ({} tentatives étouffées pendant le backoff)",
                            self.name,
                            skipped
                        );
                    }
                    let bal_str = ctx
                        .client
                        .balance(&self.wallet.address)
                        .await
                        .unwrap_or_else(|_| "0".to_string());
                    self.cached_balance = bal_str.parse::<f64>().unwrap_or(0.0);
                }
                Err(e) => {
                    if e.is_state_error() {
                        // Erreur d'ÉTAT (coordinator à sec) : backoff
                        // exponentiel + warn throttlé (1 ligne/min max,
                        // flotte entière).
                        let backoff =
                            self.refuel_backoff.on_state_failure(Instant::now());
                        if let Some(suppressed) =
                            log_throttle::allow("refuel_state_error", WARN_THROTTLE_PERIOD)
                        {
                            tracing::warn!(
                                "[{}] Refuel failed (erreur d'état, backoff {:.0?}): {:#} — {} warns similaires étouffés sur {:?}",
                                self.name,
                                backoff,
                                e,
                                suppressed,
                                WARN_THROTTLE_PERIOD
                            );
                        }
                    } else {
                        // Erreur transitoire (réseau, 5xx) : comportement
                        // historique — warn direct, retry au tick suivant.
                        tracing::warn!("[{}] Refuel failed: {:#}", self.name, e);
                    }
                    let _ = ctx.metrics_tx.try_send(MetricEvent::AgentError {
                        agent_name: self.name.clone(),
                        error: format!("refuel failed: {:#}", e),
                    });
                    return Ok(());
                }
            }
        }

        // Game tick every tick (frequency controlled by interval_ms)
        self.game_tick(ctx).await?;

        // ── PMS send loop: sends_per_tick sequential transactions ──
        // Each send depends on the previous one's UTXO output being committed,
        // which happens synchronously in wallet_send_simple.
        for _round in 0..self.sends_per_tick {
            // Decide whether to send PMS this round
            let (should_send, peer_idx, amount_str) = {
                let mut rng = rand::rng();
                let send = rng.random::<f64>() <= self.send_probability;
                let idx: usize = rng.random_range(0..usize::MAX);
                let amount = rng.random_range(self.min_amount..=self.max_amount);
                (send, idx, format!("{:.2}", amount))
            };

            if !should_send {
                continue;
            }

            // Pick a random peer (not self)
            let peers = ctx.peer_registry.read().await;
            let others: Vec<_> = peers.iter().filter(|p| p.name != self.name).collect();
            if others.is_empty() {
                break;
            }
            let target = others[peer_idx % others.len()].clone();
            drop(peers);

            // Send PMS
            match ctx
                .client
                .send_simple(&SendSimpleRequest {
                    private_key_b64: self.wallet.private_key_b64.clone(),
                    to: target.address.clone(),
                    amount: amount_str.clone(),
                    asset_id: None,
                })
                .await
            {
                Ok(resp) => {
                    let block_id = resp.data.block_id.unwrap_or_default();

                    ctx.comms
                        .send_to(
                            &target.name,
                            AgentMessage::TxNotification {
                                from: self.name.clone(),
                                to: target.name.clone(),
                                amount: amount_str.clone(),
                                block_id: block_id.clone(),
                            },
                        )
                        .await;

                    let _ = ctx.metrics_tx.try_send(MetricEvent::TransactionSent {
                        agent_name: self.name.clone(),
                        block_id,
                        amount: amount_str,
                        latency: resp.latency,
                    });
                    SIM_TX_SENT
                        .with_label_values(&[group_of(&self.name), "pms_send"])
                        .inc();
                }
                Err(e) => {
                    let reason = classify_error(&e);
                    SIM_TX_FAILED
                        .with_label_values(&[group_of(&self.name), "pms_send", reason])
                        .inc();
                    let _ = ctx.metrics_tx.try_send(MetricEvent::AgentError {
                        agent_name: self.name.clone(),
                        error: format!("{:#}", e),
                    });
                    // Stop sending more in this tick on error (likely UTXO exhaustion)
                    break;
                }
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::client::DagClient;
    use super::*;
    use crate::config::ServerTarget;
    use crate::types::WalletInfo;
    use axum::extract::State;
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::Router;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::Arc;

    /// Réponse 422 de production, rejouée verbatim (testnet 2026-07-09,
    /// coordinator à sec — l'incident qui a motivé le backoff).
    const PROD_422_BODY: &str =
        r#"{"error":"insufficient balance: available=0.07962557, required=51.5000001"}"#;

    #[derive(Clone)]
    struct MockGateway {
        refuel_ok: Arc<AtomicBool>,
        send_hits: Arc<AtomicU64>,
    }

    /// Mock gateway au boundary HTTP (axum, comme le vrai dashboard web).
    /// Tant que `refuel_ok` est false : send-simple → 422 de prod, balance →
    /// wallet quasi vide. Une fois true : send-simple → 200, balance → 55 PMS.
    /// Compte les hits send-simple pour prouver la suppression du hot-loop.
    async fn spawn_mock_gateway(
        refuel_ok: Arc<AtomicBool>,
        send_hits: Arc<AtomicU64>,
    ) -> String {
        async fn send_simple(State(gw): State<MockGateway>) -> (StatusCode, String) {
            gw.send_hits.fetch_add(1, Ordering::SeqCst);
            if gw.refuel_ok.load(Ordering::SeqCst) {
                (
                    StatusCode::OK,
                    r#"{"block_id":"aabbccddeeff00112233","fee":"0.1","error":null}"#.to_string(),
                )
            } else {
                (StatusCode::UNPROCESSABLE_ENTITY, PROD_422_BODY.to_string())
            }
        }

        async fn balance(State(gw): State<MockGateway>) -> (StatusCode, String) {
            let bal = if gw.refuel_ok.load(Ordering::SeqCst) { "55.0" } else { "0.05" };
            (StatusCode::OK, format!(r#"{{"balance":"{bal}"}}"#))
        }

        let app = Router::new()
            .route("/v1/wallet/send-simple", post(send_simple))
            .route("/v1/balance", post(balance))
            .with_state(MockGateway {
                refuel_ok,
                send_hits,
            });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.ok();
        });
        format!("http://{addr}")
    }

    fn test_wallet(name: &str) -> WalletInfo {
        WalletInfo {
            address: format!("pms1{name}"),
            private_key_b64: "dGVzdC1rZXk=".to_string(),
            private_key_hex: String::new(),
            public_key_hex: "00".to_string(),
            x25519_pub_hex: "00".to_string(),
            mnemonic_words: None,
        }
    }

    /// Construit l'AgentContext de test. Retourne aussi les receivers des
    /// channels : le test doit les garder vivants pour que les try_send des
    /// agents ne voient pas un canal fermé.
    fn test_ctx(
        base_url: String,
    ) -> (
        AgentContext,
        mpsc::Receiver<AgentMessage>,
        mpsc::Receiver<MetricEvent>,
    ) {
        let (log_tx, log_rx) = mpsc::channel(64);
        let (metrics_tx, metrics_rx) = mpsc::channel(1024);
        let ctx = AgentContext {
            client: DagClient::new(&ServerTarget {
                url: base_url,
                admin_token: None,
                api_key: None,
                ledger_id: None,
                accept_invalid_certs: true,
            }),
            gemini: None,
            comms: crate::comms::CommsRouter::new(log_tx),
            metrics_tx,
            peer_registry: std::sync::Arc::new(tokio::sync::RwLock::new(vec![])),
            cancel: tokio_util::sync::CancellationToken::new(),
            game_engines: vec![],
            game_engine: None,
            coordinator_wallet: Some(test_wallet("coordinator")),
        };
        (ctx, log_rx, metrics_rx)
    }

    /// Chemin réel de bout en bout : tick → refuel → HTTP 422 (réponse de
    /// prod verbatim) → classification erreur d'état → backoff → skip des
    /// ticks suivants → récupération après refinancement.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_refuel_backoff_end_to_end() {
        let refuel_ok = Arc::new(AtomicBool::new(false));
        let send_hits = Arc::new(AtomicU64::new(0));
        let base_url = spawn_mock_gateway(refuel_ok.clone(), send_hits.clone()).await;
        println!("mock gateway: {base_url}");

        let (ctx, _log_rx, _metrics_rx) = test_ctx(base_url);
        let (_inbox_tx, inbox_rx) = mpsc::channel(8);
        let mut agent = RandomAgent::new(
            "spammer-test".to_string(),
            test_wallet("spammer-test"),
            inbox_rx,
            0.1,
            1.0,
            0.0, // send_probability 0 : pas de sends parasites
            1,
            None,
        );
        // Backoff court pour le test (la prod utilise 30s → 15min)
        agent.refuel_backoff =
            StateBackoff::new(Duration::from_millis(500), Duration::from_secs(1));

        // ── Phase 1 : coordinator à sec — 20 ticks rapprochés ──
        for _ in 0..20 {
            agent.tick(&ctx).await.unwrap();
        }
        let hits_phase1 = send_hits.load(Ordering::SeqCst);
        println!(
            "Phase 1 (coordinator à sec): 20 ticks → {hits_phase1} requête(s) HTTP send-simple (avant fix: 20), backoff actif = {}",
            agent.refuel_backoff.is_active()
        );
        assert_eq!(
            hits_phase1, 1,
            "le backoff doit étouffer les retries tick par tick"
        );
        assert!(agent.refuel_backoff.is_active());

        // ── Phase 2 : coordinator refinancé, le backoff expire ──
        refuel_ok.store(true, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(700)).await; // > 500ms × 1.2 jitter
        agent.tick(&ctx).await.unwrap();
        let hits_phase2 = send_hits.load(Ordering::SeqCst);
        println!(
            "Phase 2 (refinancé): {hits_phase2} requêtes cumulées, balance = {:.2} PMS, backoff actif = {}",
            agent.cached_balance,
            agent.refuel_backoff.is_active()
        );
        assert_eq!(hits_phase2, 2, "une seule tentative de refuel à l'expiration");
        assert!(
            !agent.refuel_backoff.is_active(),
            "backoff levé après refuel réussi"
        );
        assert!(
            agent.cached_balance >= LOW_BALANCE_THRESHOLD,
            "balance rafraîchie après refuel: {}",
            agent.cached_balance
        );
    }
}
