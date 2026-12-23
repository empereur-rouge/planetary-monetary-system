// pms-server/src/api/tasks — Background tasks (fee distribution, inflation mint, activity backfill).

use super::state::AppState;
use crate::read_only::ReadOnlyReason;
use pms_storage::{ConfigStorage, DagStorage, GovernanceStorage};
use std::time::Duration;

/// Intervalle de scan de la tâche d'auto-enact de gouvernance (spec §6). Les
/// timelocks sont en jours ; un scan par minute est largement assez fin et reste
/// bon marché (listing d'un CF à faible cardinalité). Il assure aussi que les
/// propositions *instantanées* (resserrage, `enact_after == announced_at`) faites
/// hors `admin_update_config` soient appliquées sous une minute.
const GOVERNANCE_ENACT_SCAN_SECS: u64 = 60;

/// Spawns the fee distribution task if enabled in configuration.
/// Public for testing integration.
pub fn spawn_fee_distributor_task(state: AppState) {
    let settings = &state.settings;
    if settings.fees.distribution_interval_sec > 0 {
        let state_distrib = state.clone();
        let interval_sec = settings.fees.distribution_interval_sec;

        // Only run if Coordinator or Dev
        tokio::spawn(async move {
            tracing::info!(
                "⏰ Fee Distribution Service started (interval: {}s)",
                interval_sec
            );
            let mut interval = tokio::time::interval(Duration::from_secs(interval_sec));

            // consume first tick (immediate)
            interval.tick().await;

            loop {
                interval.tick().await; // Wait for next tick

                // Skip the entire round when the engine is in read-only
                // mode — distribution produces a Reward block, and we
                // promised callers no new blocks while armed. Fees keep
                // accumulating in the pool; once the guard disarms the
                // next tick will flush them out without loss.
                if state_distrib.read_only.is_armed() {
                    tracing::debug!(
                        target = "fee_distribution",
                        reason = state_distrib.read_only.reason().as_str(),
                        "skipping fee distribution: engine is read-only"
                    );
                    continue;
                }

                // 1. Distribute main ledger
                distribute_for_ledger(&state_distrib).await;

                // 2. Distribute each custom ledger from the registry
                if let Some(ref mgr) = state_distrib.ledger_mgr {
                    for lid in mgr.list_ids() {
                        if lid == pms_config::MAIN_LEDGER_ID {
                            continue;
                        }

                        let pool = state_distrib.fee_pool_registry.get_or_create(&lid);
                        // Skip if pool is empty (no fees/refunds pending)
                        if !pool.read().await.has_fees() {
                            continue;
                        }

                        // Per-ledger AppState with correct adapter/store/pool
                        if let Some(instance) = mgr.get(&lid) {
                            distribute_for_ledger(&state_distrib.for_ledger(&instance)).await;
                        }
                    }
                }
            }
        });
    }
}

/// Run fee distribution for a single ledger's AppState.
pub async fn distribute_for_ledger(state: &AppState) {
    let pool_total = state.fee_pool.read().await.total_fees;

    match crate::fee_distribution::perform_fee_distribution(state, None).await {
        Ok(res) => {
            if res.success && res.total_distributed != "0" {
                tracing::info!(
                    "✅ [{}] Fee distribution: {} PMS to {} recipients",
                    state.ledger_id,
                    res.total_distributed,
                    res.num_recipients
                );
            } else if !res.success {
                tracing::warn!(
                    pool_total = %pool_total,
                    ledger = %state.ledger_id,
                    "⚠️ [{}] Fee distribution FAILED (success=false). \
                     Possible causes: empty tips (DAG over-pruned) or not coordinator. \
                     Fees are accumulating and NOT being distributed.",
                    state.ledger_id
                );
            }
            // Note: success=true with total=0 means no fees to distribute (normal)
        }
        Err(e) => {
            tracing::error!(
                pool_total = %pool_total,
                ledger = %state.ledger_id,
                error = %e,
                "❌ [{}] Fee distribution ERROR — fees blocked! \
                 Pool has {} PMS waiting. Error: {}",
                state.ledger_id, pool_total, e
            );
        }
    }
}

/// Spawns the scheduled inflation mint task if enabled in configuration.
pub fn spawn_inflation_mint_task(state: AppState) {
    let settings = &state.settings;
    if settings.fees.daily_inflation_enabled && settings.fees.annual_inflation_percent > 0.0 {
        let state_inflation = state.clone();
        let interval_sec = settings.fees.daily_inflation_interval_sec;

        tokio::spawn(async move {
            tracing::info!(
                "📊 Inflation Mint Service started (interval: {}s, rate: {}%/year)",
                interval_sec,
                state_inflation.settings.fees.annual_inflation_percent
            );
            let mut interval = tokio::time::interval(Duration::from_secs(interval_sec));

            // consume first tick (immediate)
            interval.tick().await;

            loop {
                interval.tick().await;

                // Same rationale as `spawn_fee_distributor_task`: skip
                // the round under read-only mode. Inflation mint is a
                // strictly additive operation — deferring a single
                // round just delays inflation by `interval_sec`,
                // which is harmless.
                if state_inflation.read_only.is_armed() {
                    tracing::debug!(
                        target = "inflation_mint",
                        reason = state_inflation.read_only.reason().as_str(),
                        "skipping inflation mint: engine is read-only"
                    );
                    continue;
                }

                match crate::fee_distribution::perform_daily_inflation_mint(&state_inflation).await
                {
                    Ok(res) => {
                        if res.success && res.total_distributed != "0" {
                            tracing::info!(
                                "📊 Inflation mint success: {} PMS distributed",
                                res.total_distributed
                            );
                        }
                    }
                    Err(e) => {
                        tracing::error!("❌ Inflation mint failed: {}", e);
                    }
                }
            }
        });
    }
}

/// Spawns the periodic reserve-snapshot task (protocole 2.6, v0.10.0).
///
/// Quand `[reserves].enabled = true`, calcule toutes les `interval_secs`
/// un snapshot agrégé de l'état UTXO (state_root + supply par asset) et
/// l'ancre dans le DAG via un bloc `ReserveSnapshot` signé Coordinator.
///
/// CRITICAL: produit des blocs → check `read_only.is_armed()` à chaque
/// itération (le middleware HTTP ne couvre pas les boucles de fond).
pub fn spawn_reserve_snapshot_task(state: AppState) {
    let settings = &state.settings;
    if !settings.reserves.enabled {
        return;
    }
    let interval_sec = settings.reserves.interval_secs.max(60);
    let state_reserves = state.clone();

    tokio::spawn(async move {
        tracing::info!(
            "🏦 Reserve Snapshot Service started (interval: {}s)",
            interval_sec
        );
        let mut interval = tokio::time::interval(Duration::from_secs(interval_sec));
        interval.tick().await; // consume first tick (immediate)

        loop {
            interval.tick().await;

            if state_reserves.read_only.is_armed() {
                tracing::debug!(
                    target = "reserve_snapshot",
                    reason = state_reserves.read_only.reason().as_str(),
                    "skipping reserve snapshot: engine is read-only"
                );
                continue;
            }

            // perform_reserve_snapshot logge déjà l'ancrage (block, root, count)
            match crate::api_fn::reserves::perform_reserve_snapshot(&state_reserves).await {
                Ok(_) => {}
                Err(crate::api_fn::reserves::SnapshotError::Busy) => {
                    tracing::info!("reserve snapshot skipped: another one is running");
                }
                Err(e) => tracing::error!("❌ Reserve snapshot failed: {}", e),
            }
        }
    });
}

/// Spawns the governance auto-enact task (plan §4 / spec §6).
///
/// Scanne le CF `governance_proposals` pour les propositions `Pending` dont le
/// timelock est écoulé (`enact_after_ms <= now`) et forge un `GovernanceEnact`
/// pour chacune. L'enact est **idempotent** : si une proposition a déjà été
/// enactée (course avec l'endpoint manuel) ou annulée, `persist_block` la rejette
/// (check de statut). L'opérateur peut toujours forcer l'enact dès l'expiration
/// via `POST /admin/governance/enact/{id}` sans attendre le tick.
///
/// CRITICAL: produit des blocs → check `read_only.is_armed()` à chaque itération
/// (le middleware HTTP ne couvre pas les boucles de fond — règle CLAUDE.md).
pub fn spawn_governance_enact_task(state: AppState) {
    let st = state.clone();
    tokio::spawn(async move {
        tracing::info!(
            "🏛️ Governance auto-enact task started (interval: {}s)",
            GOVERNANCE_ENACT_SCAN_SECS
        );
        let mut interval = tokio::time::interval(Duration::from_secs(GOVERNANCE_ENACT_SCAN_SECS));
        interval.tick().await; // consume immediate first tick

        loop {
            interval.tick().await;
            if st.read_only.is_armed() {
                tracing::debug!(
                    target = "governance",
                    reason = st.read_only.reason().as_str(),
                    "skipping governance auto-enact: engine is read-only"
                );
                continue;
            }
            governance_enact_tick(&st).await;
        }
    });
}

/// Période de la tâche d'alignement des profils de lancement des ledgers custom.
pub const LEDGER_PROFILE_SYNC_SECS: u64 = 30;

/// Spawns la tâche d'alignement des ledgers custom sur le profil `closed_loop`
/// du main (0.35.0).
///
/// Réveillée par [`pms_event::PmsEvent::LaunchProfileChanged`] sur le bus du
/// main — émis par le consensus quel que soit le chemin du changement
/// (`ConfigUpdate` brut, enact, synchro) —, donc sans délai ; et toutes les 30 s
/// (`LEDGER_PROFILE_SYNC_SECS`) pour reprendre un alignement qui a échoué ou un
/// événement perdu (bus saturé). Le démarrage et la création d'un ledger
/// alignent aussi, directement. Coordinator seulement (un suiveur reçoit les
/// blocs par la synchro).
///
/// CRITICAL: produit des blocs → check `read_only.is_armed()` à chaque passage.
pub fn spawn_ledger_profile_sync_task(state: AppState) {
    if !state.is_coordinator() {
        return;
    }
    // Abonnement AVANT le spawn : un changement de profil juste après ne peut
    // pas être manqué.
    let mut events = state.srv.adapter_arc().event_bus().map(|bus| bus.subscribe());
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(LEDGER_PROFILE_SYNC_SECS));
        interval.tick().await; // consume immediate first tick
        loop {
            match events.as_mut() {
                Some(rx) => tokio::select! {
                    _ = interval.tick() => {}
                    ev = rx.recv() => match ev {
                        Ok(pms_event::PmsEvent::LaunchProfileChanged { .. }) => {}
                        Ok(_) => continue,
                        // Retard : des événements ont été perdus, on aligne.
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                            events = None;
                            continue;
                        }
                    },
                },
                None => {
                    interval.tick().await;
                }
            }
            if state.read_only.is_armed() {
                tracing::debug!(
                    target = "pms_launch",
                    reason = state.read_only.reason().as_str(),
                    "skipping ledger profile sync: engine is read-only"
                );
                continue;
            }
            match crate::api::launch_guard::sync_ledger_profiles(&state).await {
                Ok(sync) if !sync.adopted.is_empty() => {
                    tracing::info!(
                        target = "pms_launch",
                        ledgers = ?sync.adopted,
                        "custom ledgers aligned on the main ledger's closed_loop"
                    );
                }
                Ok(_) => {}
                Err(e) => tracing::error!(target = "pms_launch", "{e:#}"),
            }
        }
    });
}

/// Période de la tâche du jour du DAG (0.35.0 A6). Un `ChainDay` est forgé au
/// plus tard une minute après minuit UTC.
pub const CHAIN_DAY_SECS: u64 = 60;

/// Spawns la tâche du **jour du DAG** (0.35.0 A6) : sur chaque ledger qui en a
/// besoin (`RuntimeConfig::needs_chain_day` : limites journalières, politique de jeu,
/// récompenses aux détenteurs), forge un `PlainPayload::ChainDay` dès que le jour UTC dépasse celui du DAG.
/// Coordinator seulement (un suiveur reçoit les blocs par la synchro).
///
/// Sans elle, le jour du DAG ne change pas et les compteurs journaliers
/// s'accumulent : les limites deviennent plus strictes, jamais plus lâches.
///
/// CRITICAL: produit des blocs → check `read_only.is_armed()` à chaque passage.
pub fn spawn_chain_day_task(state: AppState) {
    if !state.is_coordinator() {
        return;
    }
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(CHAIN_DAY_SECS));
        loop {
            // Premier passage immédiat : un démarrage après minuit avance le jour
            // sans attendre une minute.
            interval.tick().await;
            if state.read_only.is_armed() {
                tracing::debug!(
                    target = "pms_limits",
                    reason = state.read_only.reason().as_str(),
                    "skipping chain day: engine is read-only"
                );
                continue;
            }
            chain_day_tick(&state, pms_utils::ts_ms()).await;
        }
    });
}

/// L'état de `state` et celui de chaque autre ledger du moteur : les tâches
/// du Coordinator qui forgent un bloc par ledger les parcourent tous.
fn ledger_targets(state: &AppState) -> Vec<AppState> {
    let mut targets = vec![state.clone()];
    if let Some(mgr) = &state.ledger_mgr {
        for instance in mgr.list_all() {
            if instance.id != state.ledger_id {
                targets.push(state.for_ledger(&instance));
            }
        }
    }
    targets
}

/// Un passage de [`spawn_chain_day_task`] à l'instant `now_ms` : forge le
/// `ChainDay` de chaque ledger en retard. Renvoie `(ledger, jour)` des blocs
/// acceptés. `pub` pour être testable sans attendre le tick.
pub async fn chain_day_tick(state: &AppState, now_ms: u64) -> Vec<(String, u64)> {
    let targets = ledger_targets(state);
    let today = pms_config::utc_day(now_ms);
    let mut advanced = Vec::new();
    for st in targets {
        match st.store.get_runtime_config() {
            // Cf. `RuntimeConfig::needs_chain_day` (limites, jeu, récompenses).
            Ok(cfg) if cfg.needs_chain_day() => {}
            Ok(_) => continue,
            Err(e) => {
                tracing::warn!(target = "pms_limits", ledger = %st.ledger_id, "chain day: config unreadable: {e}");
                continue;
            }
        }
        if st.srv.adapter_arc().chain_day().is_none_or(|current| current >= today) {
            continue;
        }
        let forged = crate::api_fn::market::forge_persist_plain(
            &st,
            pms_types::PlainPayload::ChainDay { day: today },
            "chain day",
        )
        .await;
        match forged {
            Ok(_) => {
                tracing::info!(target = "pms_limits", ledger = %st.ledger_id, day = today, "chain day written");
                advanced.push((st.ledger_id.clone(), today));
            }
            Err(e) => tracing::warn!(target = "pms_limits", ledger = %st.ledger_id, "chain day: {e:?}"),
        }
    }
    advanced
}

/// Un passage de scan : enacte toute proposition `Pending` dont le timelock est
/// écoulé, sur le ledger main PUIS sur chaque ledger custom (chacun a sa config
/// gouvernée et ses propositions, 0.36.0 B1d). `pub` pour être testable
/// directement (sans attendre le tick).
pub async fn governance_enact_tick(state: &AppState) {
    // Coordinator-only — comme `perform_fee_distribution` / `perform_daily_inflation_mint`
    // (tâches de fond qui produisent des blocs). Sans ce gate, un follower forgerait
    // un `GovernanceEnact` à chaque tick, rejeté par le single-writer (persist) →
    // warn-spam + dépendance à un backstop d'une autre couche. On co-localise le
    // gate avec le producteur. En dev (pas de clé coordinateur) tout le monde forge.
    let is_coordinator = state.is_coordinator();
    if !is_coordinator {
        return;
    }
    enact_due_proposals(state).await;
    // 0.36.0 B1d — un ledger custom a sa propre config gouvernée (interrupteurs,
    // `SetGamePolicy`) et ses propres propositions (`/l/{id}/admin/governance`).
    if let Some(mgr) = state.ledger_mgr.as_ref() {
        let now = pms_utils::ts_ms();
        for inst in mgr.list_all() {
            // L'état du ledger (un `Server` complet) n'est construit que s'il a
            // une proposition échue.
            if inst.id != pms_config::MAIN_LEDGER_ID && has_due_proposal(inst.store.as_ref(), now) {
                enact_due_proposals(&state.for_ledger(&inst)).await;
            }
        }
    }
}

fn has_due_proposal(store: &(impl GovernanceStorage + ConfigStorage), now: u64) -> bool {
    let cfg = store.get_runtime_config().ok();
    store
        .list_governance_proposals()
        .is_ok_and(|ps| ps.iter().any(|r| auto_enactable(r, cfg.as_ref(), now)))
}

/// A proposal the auto-enact applies at `now`: pending, past `enact_after`,
/// and — on a ledger with an approver set — not a loosening the set in force
/// did not approve (0.37.0 B4e: that one never passes, it is not retried; it
/// stays listed, to cancel or re-propose with its approvals). A refusal that
/// clears with time (the re-derived notice) is retried.
fn auto_enactable(
    r: &pms_config::GovernanceProposalRecord,
    cfg: Option<&pms_config::RuntimeConfig>,
    now: u64,
) -> bool {
    r.status == pms_config::GovernanceStatus::Pending
        && r.enact_after_ms <= now
        && cfg.is_none_or(|c| {
            pms_core::validations::cold_authority::enact_authorized(&r.update, r.approved_under.as_deref(), c)
                .is_ok()
        })
}

/// Applique les propositions échues du ledger servi par `state`.
async fn enact_due_proposals(state: &AppState) {
    let now = pms_utils::ts_ms();
    let proposals = match state.store.list_governance_proposals() {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!(target = "governance", "auto-enact: list failed: {e}");
            return;
        }
    };
    let cfg = state.store.get_runtime_config().ok();
    for rec in proposals.iter().filter(|r| auto_enactable(r, cfg.as_ref(), now)) {
        match crate::api_fn::governance::do_enact(
            state,
            &rec.proposal_id,
            "auto-enact (timelock elapsed)".to_string(),
        )
        .await
        {
            Ok(block_id) => tracing::info!(
                target = "governance",
                ledger = %state.ledger_id,
                proposal_id = %rec.proposal_id,
                %block_id,
                "🏛️ auto-enacted proposal (timelock elapsed)"
            ),
            Err(e) => tracing::warn!(
                target = "governance",
                ledger = %state.ledger_id,
                proposal_id = %rec.proposal_id,
                "auto-enact failed (possibly enacted/cancelled concurrently): {e}"
            ),
        }
    }
}

/// Spawns the activity-retention task (audit follow-up to v0.7.4).
///
/// When `[health].activity_retention_days` is set in the config, this
/// task wakes every 24 hours, computes
/// `cutoff = now - retention_days × 86400 × 1000`, and calls
/// `RocksStore::purge_activity_before(cutoff)` so the
/// `addr_activity` / `addr_type_activity` / `activity_items` CFs stay
/// bounded over time.
///
/// `None` retention disables the task entirely (default — preserves
/// pre-0.7.4 behaviour for existing deployments). The compliance log
/// is intentionally NOT touched by this task: it's regulatory audit
/// material and the operator must explicitly opt in via
/// `POST /admin/purge-compliance-log`.
pub fn spawn_activity_retention_task(state: AppState) {
    let Some(retention_days) = state.settings.health.activity_retention_days else {
        return;
    };
    if retention_days == 0 {
        tracing::warn!(
            target = "activity_retention",
            "activity_retention_days = 0 ignored (would purge everything every day); \
             set None to disable, or a positive integer for a real retention window"
        );
        return;
    }

    tokio::spawn(async move {
        // First sweep happens 1h after boot — gives the engine time to
        // settle before we add scan pressure on the activity CFs.
        let initial_delay = Duration::from_secs(3600);
        let interval_dur = Duration::from_secs(86_400); // 24h between sweeps

        tracing::info!(
            target = "activity_retention",
            retention_days,
            initial_delay_secs = initial_delay.as_secs(),
            interval_secs = interval_dur.as_secs(),
            "activity retention task started"
        );

        tokio::time::sleep(initial_delay).await;
        let mut interval = tokio::time::interval(interval_dur);
        // Consume the immediate first tick — we already slept above.
        interval.tick().await;

        loop {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            let cutoff_ms =
                now_ms.saturating_sub((retention_days.saturating_mul(86_400_000)) as i64);

            let store = state.store.clone();
            let cutoff = cutoff_ms;
            let result =
                tokio::task::spawn_blocking(move || store.purge_activity_before(cutoff)).await;

            match result {
                Ok(Ok(stats)) => {
                    tracing::info!(
                        target = "activity_retention",
                        scanned = stats.scanned,
                        deleted = stats.deleted,
                        cutoff_ms = stats.cutoff_ms,
                        "activity retention sweep done"
                    );
                }
                Ok(Err(e)) => {
                    tracing::error!(
                        target = "activity_retention",
                        error = %e,
                        "activity retention sweep FAILED — will retry on next interval"
                    );
                }
                Err(e) => {
                    tracing::error!(
                        target = "activity_retention",
                        error = %e,
                        "activity retention task panicked — will retry on next interval"
                    );
                }
            }

            interval.tick().await;
        }
    });
}

/// Spawns the metrics sampler (item 4, v0.7.4).
///
/// Most operator-facing signals are gauges that can't be incremented from
/// the hot path — the persist queue depth, the in-memory UTXO set size,
/// the fee pool balance — so we read them on a fixed cadence (5s) and
/// publish into Prometheus. The same loop drives the global RocksDB
/// stall counter by polling `is-write-stopped` and adding the sampling
/// interval whenever it's `1`.
///
/// 5s is a deliberate compromise: tight enough that a stall surfaces in
/// the next Prometheus scrape, loose enough that the sampler itself is
/// not visible on a flame graph. Each tick walks `ledger_mgr.list_ids()`
/// — that's bounded (1 main + N custom ledgers) and each call is O(1)
/// against in-memory state.
pub fn spawn_metrics_sampler_task(state: AppState) {
    const SAMPLE_INTERVAL: Duration = Duration::from_secs(5);

    tokio::spawn(async move {
        tracing::info!(
            target = "pms_metrics",
            "Metrics sampler started (interval: {:?})",
            SAMPLE_INTERVAL
        );
        let mut interval = tokio::time::interval(SAMPLE_INTERVAL);
        // Consume the first immediate tick so samples start one full
        // interval after boot — gives the rest of the system time to
        // settle and avoids reporting transient zero values.
        interval.tick().await;

        // Per-ledger memory of the previous bloom counter values so
        // we can convert the per-store cumulative atomics into the
        // global Prometheus IntCounters with correct deltas.
        let mut prev_bloom: std::collections::HashMap<String, (u64, u64)> =
            std::collections::HashMap::new();

        // Per-ledger memory of the previous `pms_blocks_persisted_total`
        // counter value + the previous EWMA reading. Used to compute the
        // smoothed `pms_blocks_per_second_ewma` gauge each tick — see
        // `update_blocks_per_second_ewma` below for the math.
        let mut prev_blocks: std::collections::HashMap<String, (u64, f64)> =
            std::collections::HashMap::new();

        loop {
            interval.tick().await;

            // ---- main ledger (always present) ----------------------
            sample_ledger(
                &state.ledger_id,
                &*state.srv.adapter_arc(),
                &state.fee_pool,
                state.store.is_write_stopped(),
                &state.store,
                &mut prev_bloom,
            )
            .await;
            update_blocks_per_second_ewma(&state.ledger_id, &mut prev_blocks);

            // ---- custom ledgers from the registry ------------------
            if let Some(ref mgr) = state.ledger_mgr {
                for lid in mgr.list_ids() {
                    if lid == pms_config::MAIN_LEDGER_ID {
                        continue;
                    }
                    let Some(instance) = mgr.get(&lid) else {
                        continue;
                    };
                    let pool = state.fee_pool_registry.get_or_create(&lid);
                    sample_ledger(
                        &lid,
                        &*instance.adapter,
                        &pool,
                        instance.store.is_write_stopped(),
                        &instance.store,
                        &mut prev_bloom,
                    )
                    .await;
                    update_blocks_per_second_ewma(&lid, &mut prev_blocks);
                }
            }
        }
    });
}

/// Update the smoothed `pms_blocks_per_second_ewma{ledger_id}` gauge
/// from the cumulative `pms_blocks_persisted_total{ledger_id}` counter.
///
/// **EWMA** (exponentially weighted moving average) with `α = 0.2`:
///
/// ```text
///   instant_rate = (current_count - previous_count) / SAMPLE_INTERVAL_SECS
///   ewma         = α * instant_rate + (1 - α) * previous_ewma
/// ```
///
/// `α = 0.2` means each new 5 s sample contributes 20 % to the
/// displayed value while 80 % is retained from history — effective
/// smoothing window ~25 s. Tuned to match the natural cadence of the
/// `background_persist_task` drain bursts (one WriteBatch every
/// ~5-10 s under load) so a single batch landing inside one sample
/// window doesn't move the displayed rate by more than ~20 % of its
/// peak. The dashboard reading this gauge sees the **honest sustained
/// throughput**, never the sub-second drain-burst artifacts.
///
/// First sample (no prior counter value yet) is skipped — we'd need to
/// know the boot time to compute a meaningful rate, and reporting 0 or
/// `current_count / sample_interval` would both be misleading.
fn update_blocks_per_second_ewma(
    ledger_id: &str,
    prev: &mut std::collections::HashMap<String, (u64, f64)>,
) {
    const SAMPLE_INTERVAL_SECS: f64 = 5.0;
    const ALPHA: f64 = 0.2;

    let cur_count = crate::metrics::BLOCKS_PERSISTED
        .with_label_values(&[ledger_id])
        .get();

    match prev.get(ledger_id).copied() {
        None => {
            // First observation — store the baseline, don't publish a
            // rate yet (nothing to compare against). The next tick
            // produces the first real EWMA value.
            prev.insert(ledger_id.to_string(), (cur_count, 0.0));
        }
        Some((prev_count, prev_ewma)) => {
            // Counter is monotonic — `cur_count >= prev_count` always.
            // Use saturating subtraction to be safe against any future
            // counter reset (e.g. a Prometheus client library bug we
            // can't see today).
            let delta = cur_count.saturating_sub(prev_count);
            let instant_rate = delta as f64 / SAMPLE_INTERVAL_SECS;
            let ewma = ALPHA * instant_rate + (1.0 - ALPHA) * prev_ewma;

            crate::metrics::BLOCKS_PER_SECOND_EWMA
                .with_label_values(&[ledger_id])
                .set(ewma);

            prev.insert(ledger_id.to_string(), (cur_count, ewma));
        }
    }
}

/// Sample one ledger's gauges and feed them into the Prometheus registry.
/// Defined out-of-line so the loop above stays readable.
async fn sample_ledger(
    ledger_id: &str,
    adapter: &(dyn pms_interface::NetDagAdapter + 'static),
    fee_pool: &crate::fee_pool::SharedFeePool,
    is_write_stopped: Option<bool>,
    store: &pms_storage::rocks_store::store::RocksStore,
    prev_bloom: &mut std::collections::HashMap<String, (u64, u64)>,
) {
    use crate::metrics::{
        FEE_POOL_TOTAL, PERSIST_QUEUE_CAPACITY, PERSIST_QUEUE_DEPTH, ROCKSDB_WRITE_STALLED_SECONDS,
        UTXO_SET_SIZE,
    };
    use std::sync::atomic::Ordering;

    // Persist queue gauges. `None` from the adapter means the backend
    // doesn't expose this introspection (e.g. mock adapters in tests);
    // skip rather than publish a misleading zero.
    if let Some((depth, capacity)) = adapter.persist_queue_depth() {
        PERSIST_QUEUE_DEPTH
            .with_label_values(&[ledger_id])
            .set(depth as i64);
        PERSIST_QUEUE_CAPACITY
            .with_label_values(&[ledger_id])
            .set(capacity as i64);
    }

    if let Some(size) = adapter.utxo_set_size().await {
        UTXO_SET_SIZE
            .with_label_values(&[ledger_id])
            .set(size as i64);
    }

    // Fee pool: read the snapshot under a brief read lock. We don't hold
    // it across `await` boundaries — the lock is dropped at end of expr.
    let total = fee_pool.read().await.total_fees;
    FEE_POOL_TOTAL
        .with_label_values(&[ledger_id])
        .set(total.to_string().parse::<f64>().unwrap_or(0.0));

    // RocksDB stall counter: increment by the sampling interval *only*
    // when the property explicitly reads `true`. `None` means we don't
    // know — better to under-report than to over-report a stall.
    if matches!(is_write_stopped, Some(true)) {
        ROCKSDB_WRITE_STALLED_SECONDS.inc_by(5);
    }

    // Bloom filter outcome counters. The per-store atomics are
    // monotonic; we publish the delta against our last sample to feed
    // the global Prometheus IntCounter (which is also monotonic).
    let cur_skips = store.bloom_skips.load(Ordering::Relaxed);
    let cur_hits = store.bloom_hits.load(Ordering::Relaxed);
    let (prev_s, prev_h) = prev_bloom.get(ledger_id).copied().unwrap_or((0, 0));
    if cur_skips > prev_s {
        pms_core::metrics::PERSIST_BLOOM_SKIPS.inc_by(cur_skips - prev_s);
    }
    if cur_hits > prev_h {
        pms_core::metrics::PERSIST_BLOOM_HITS.inc_by(cur_hits - prev_h);
    }
    prev_bloom.insert(ledger_id.to_string(), (cur_skips, cur_hits));
}

/// Spawns the auto UTXO-consolidation task (recommendation #5, v0.7.5).
///
/// Bounds the per-address UTXO accumulation that fee receipts produce
/// at the coordinator's master address. Without this task an operator
/// has to remember to `POST /admin/consolidate-utxos` periodically;
/// with it the engine self-heals on a schedule.
///
/// Enabled by setting `[health].auto_consolidate_interval_secs` to a
/// positive value (recommended: `600` = 10 min). The task fires every
/// `interval_secs`, queries the UTXO count at the coordinator master
/// address, and triggers `admin_consolidate_utxos` only when the count
/// exceeds `auto_consolidate_min_utxos` (default `200`). Below the
/// threshold the loop iteration is a no-op.
///
/// Since 0.36.0 B1e it also consolidates every Coordinator sub-address
/// shard (fee outputs land on them round-robin, so each one accumulates too),
/// pauses while read-only mode is armed (it produces blocks), checks the
/// threshold with a probe bounded to `min_utxos` instead of cloning the whole
/// address, and selects inputs with a bounded scan (`consolidate_address`).
///
/// Coordinator-only: not spawned on a follower.
pub fn spawn_consolidation_task(state: AppState) {
    let Some(interval_sec) = state.settings.health.auto_consolidate_interval_secs else {
        return;
    };
    if interval_sec == 0 {
        return;
    }
    // Seul le Coordinator forge des blocs (single-writer) : un suiveur qui
    // lancerait la tâche ne produirait que des refus (0.36.0 B1e).
    if !state.is_coordinator() {
        tracing::info!(target = "consolidation", "not the Coordinator: auto-consolidation disabled");
        return;
    }
    let min_utxos = state.settings.health.auto_consolidate_min_utxos.max(2);

    tokio::spawn(async move {
        // Initial delay so we don't fight the boot-time activity backfill
        // for the storage write lock.
        tokio::time::sleep(Duration::from_secs(60)).await;
        let mut interval = tokio::time::interval(Duration::from_secs(interval_sec));
        // Consume immediate first tick — we already slept.
        interval.tick().await;

        let hrp = state.settings.address.hrp.clone();
        tracing::info!(
            target = "consolidation",
            address = %state.node_wallet.get_address(&hrp),
            shards = state.coord_shard_wallets.len(),
            interval_secs = interval_sec,
            min_utxos,
            "auto-consolidation task started"
        );

        loop {
            interval.tick().await;
            consolidation_tick(&state, min_utxos).await;
        }
    });
}

/// Un passage de la consolidation automatique : le wallet du nœud puis chaque
/// shard du Coordinator (les frais de transaction tombent sur les shards en
/// round-robin), en PMS natif. Produit des blocs : en pause tant que le mode
/// read-only est armé. Le seuil se vérifie par une sonde **bornée** à
/// `min_utxos` (avant B1e, `utxos_by_address` clonait toute la liste de
/// l'adresse à chaque passage).
pub async fn consolidation_tick(state: &AppState, min_utxos: usize) -> Vec<String> {
    let mut consolidated = Vec::new();
    if state.read_only.is_armed() {
        return consolidated;
    }
    let hrp = &state.settings.address.hrp;
    let adapter = state.srv.adapter_arc();
    let node: (&dyn pms_wallet::BlockSigner, String) =
        (&*state.node_wallet, state.node_wallet.get_address(hrp));
    let shards = state
        .coord_shard_wallets
        .iter()
        .map(|w| (w as &dyn pms_wallet::BlockSigner, w.get_address(hrp)));
    for (signer, addr) in std::iter::once(node).chain(shards) {
        let (probe, _) = adapter
            .utxos_for_selection(&addr, &None, rust_decimal::Decimal::ZERO, min_utxos)
            .await;
        if probe.len() < min_utxos {
            tracing::debug!(target = "consolidation", address = %addr, count = probe.len(), min_utxos, "below threshold");
            continue;
        }
        match crate::api_fn::consolidation::consolidate_address(state, signer, &addr, &None, 64).await {
            Ok(crate::api_fn::consolidation::ConsolidateOutcome::Consolidated(r)) => {
                consolidated.push(r.block_id);
            }
            Ok(crate::api_fn::consolidation::ConsolidateOutcome::Noop { .. }) => {}
            Err((status, error)) => {
                tracing::warn!(target = "consolidation", address = %addr, %status, error, "auto-consolidation failed");
            }
        }
    }
    consolidated
}

/// Spawns the resource-guard task (v0.7.23) — graceful read-only degradation.
///
/// On a fixed cadence (5 s) this task samples three pressure signals:
///
///   1. **cgroup memory** (used / max). On Linux + Docker (the production
///      target) this maps to the cgroup limit set by `mem_limit` in
///      `docker-compose.*.yml`, so the watcher arms read-only mode
///      *before* the kernel OOM killer fires — preferring a 503 to
///      clients over a SIGKILL that would lose the persist channel.
///   2. **Free disk percent** on the RocksDB volume. Distinct from
///      the `[health].min_disk_free_percent` "degraded" signal: this
///      threshold (`disk_critical_free_percent`) is lower so a slow-
///      leaking disk first surfaces as a healthz warning, then gates
///      writes when actually critical.
///   3. **RocksDB stall**: `is-write-stopped` (canonical signal) and
///      L0 file count crossing `rocksdb_l0_critical_files`. The L0
///      check is an early-warning that fires before RocksDB's own
///      hard `level0_stop_writes_trigger` so writes degrade gracefully
///      to 503 instead of blocking indefinitely on the producer side.
///
/// **Hysteresis** prevents flapping: ARM after 2 consecutive samples
/// (10 s) above the high watermark; DISARM after 6 consecutive samples
/// (30 s) below the low watermark. A `Manual` arm via
/// `POST /admin/read-only/arm` is **never** auto-cleared — only the
/// matching `disarm` endpoint releases it (so an operator can hold
/// the engine in read-only state during maintenance without the
/// guard fighting them).
///
/// When `[health].read_only_guard_enabled` is `false`, this task is a
/// no-op (returns immediately on spawn). Recommended `false` only for
/// benchmarks and local tests where the guard would interfere; every
/// production deployment should leave it on.
pub fn spawn_resource_guard_task(state: AppState) {
    if !state.settings.health.read_only_guard_enabled {
        tracing::info!(
            target = "read_only_guard",
            "Resource guard task disabled (health.read_only_guard_enabled = false)"
        );
        return;
    }

    let high_pct = state.settings.health.memory_high_watermark_pct;
    let low_pct = state.settings.health.memory_low_watermark_pct;
    let disk_critical_pct = state.settings.health.disk_critical_free_percent;
    let l0_critical = state.settings.health.rocksdb_l0_critical_files;
    let persist_queue_critical_pct = state
        .settings
        .health
        .persist_queue_critical_pct
        .clamp(0.0, 1.0);
    let min_arm_duration =
        Duration::from_secs(state.settings.health.read_only_min_arm_duration_secs);
    let rocks_path = std::path::PathBuf::from(&state.settings.rocks.path);

    if low_pct >= high_pct {
        tracing::error!(
            target = "read_only_guard",
            high_pct,
            low_pct,
            "memory_low_watermark_pct ({:.1}) >= memory_high_watermark_pct ({:.1}); \
             disabling resource guard to prevent flapping. Fix the config and restart.",
            low_pct,
            high_pct
        );
        return;
    }

    tokio::spawn(async move {
        const SAMPLE_INTERVAL: Duration = Duration::from_secs(5);
        // ARM after 2 consecutive over-watermark samples (10 s) for
        // memory / disk / RocksDB. PersistQueue uses a faster 1-tick
        // arm (5 s) — observed v0.7.27 testnet 2026-05-02: the
        // disarm→re-arm window let bursts saturate the channel and
        // produce 20 s `send().await` blocks before the watcher had
        // time to re-arm. Persist queue is the most time-sensitive
        // signal because the producer hits the wall in seconds, not
        // tens of seconds like memory pressure.
        //
        // DISARM after 6 consecutive under-watermark samples (30 s) —
        // intentionally asymmetric: armed is cheap (rejects writes,
        // already-running ops keep going), so we err on the side of
        // staying armed a little longer than strictly necessary.
        const ARM_TICKS_DEFAULT: u32 = 2;
        const ARM_TICKS_PERSIST: u32 = 1;
        const DISARM_TICKS: u32 = 6;

        tracing::info!(
            target = "read_only_guard",
            high_pct,
            low_pct,
            disk_critical_pct,
            l0_critical,
            persist_queue_critical_pct,
            arm_ticks_default = ARM_TICKS_DEFAULT,
            arm_ticks_persist = ARM_TICKS_PERSIST,
            disarm_ticks = DISARM_TICKS,
            min_arm_duration_secs = min_arm_duration.as_secs(),
            interval_secs = SAMPLE_INTERVAL.as_secs(),
            "Resource guard task started"
        );

        let mut interval = tokio::time::interval(SAMPLE_INTERVAL);
        // Consume immediate first tick so the first real sample lands
        // SAMPLE_INTERVAL after boot — gives RocksDB time to settle
        // and avoids a spurious arm during a heavy boot-time backfill.
        interval.tick().await;

        let mut over_count: u32 = 0;
        let mut under_count: u32 = 0;
        // Producer-side back-pressure must be observed across 2 consecutive
        // ticks (10 s of sustained signal) before it folds into
        // `persist_pressure`. v0.8.0 Phase 5 originally fast-armed on a
        // single tick of `bp_count >= 3`, which triggered a flap loop:
        // every disarm window the simulator's pent-up requests rushed the
        // channel, accumulated 3+ events in 5 s, and re-armed immediately
        // (testnet 2026-05-06 — engine read-only ~92 % of the time at
        // 1 blk/s sustained, queue depth 0). v0.8.1 raised to ≥5 events
        // or ≥2000 ms with 2-tick gate — still noisy under concurrent
        // load (testnet 25h diagnostic 2026-05-08 showed 5.5 events/tick
        // avg ⇒ ~50 % read-only uptime while engine was healthy).
        // v0.8.2: drop the count signal; arm only on `bp_max_ms ≥ 1000`
        // (real stall), still 2-tick gated.
        let mut producer_signal_consecutive: u32 = 0;
        // When the watcher arms (auto), record the wall-clock instant
        // so we can enforce `min_arm_duration` before allowing an
        // auto-disarm. Without this floor, a memtable burst that
        // crosses the high watermark for ~10 s then drops 30 s later
        // when RocksDB flushes loops the engine in/out of read-only
        // every ~1-2 minutes (testnet incident 2026-05-01). Manual
        // arms set this to `None` so the operator's `disarm` releases
        // immediately.
        let mut armed_at: Option<std::time::Instant> = None;

        loop {
            interval.tick().await;

            // ─── 1. Memory check ────────────────────────────────────
            // While clear, arm at >= high_pct. While armed, only clear
            // at < low_pct — that's the hysteresis band.
            let mem_pressure = match read_cgroup_memory_pct() {
                Some(pct) => {
                    if state.read_only.is_armed() {
                        pct >= low_pct
                    } else {
                        pct >= high_pct
                    }
                }
                None => false, // no cgroup info → don't arm on memory
            };

            // ─── 2. Disk check ──────────────────────────────────────
            let disk_pressure = crate::api_fn::healthz::disk_free_percent(&rocks_path)
                .map(|free_pct| free_pct < disk_critical_pct)
                .unwrap_or(false);

            // ─── 3. RocksDB stall check ─────────────────────────────
            let rocks_stalled = matches!(state.store.is_write_stopped(), Some(true));
            let rocks_l0_critical = state
                .store
                .l0_files()
                .map(|n| n >= l0_critical)
                .unwrap_or(false);
            let rocks_pressure = rocks_stalled || rocks_l0_critical;

            // ─── 4. Persist queue saturation check ──────────────────
            // Walks all ledgers — if ANY persist channel crosses the
            // threshold we arm read-only globally. Reason: producers
            // hitting the wall on one ledger's `send().await` will
            // block their HTTP handlers for seconds-to-minutes;
            // shedding load via 503 across the whole engine keeps
            // the SDK happy and gives the consumer headroom.
            //
            // **Two signals fold into `persist_pressure`** :
            //
            //   - point-in-time: `adapter.persist_queue_depth() ≥ threshold_pct`
            //     captures sustained saturation observable at sample time.
            //
            //   - producer-side observation (v0.8.0): drain the
            //     back-pressure accumulator from `pms_core::back_pressure`.
            //     Producers calling `send().await` that waited ≥ 500 ms
            //     have already incremented this counter — even if the
            //     channel cleared before the next sample tick.
            //
            //     v0.8.1 raised the threshold to (≥5 events OR ≥2000ms)
            //     across 2 consecutive ticks, but testnet 25h diagnostic
            //     2026-05-08 showed the count signal is intrinsically
            //     noisy under concurrent producers (240k events / 25h ≈
            //     5.5 events/tick avg) — *exactly* at the threshold,
            //     yielding ~50% read-only uptime while the engine was
            //     producing 26 blk/s with producer == consumer rate
            //     and 0 actual stalls (`pms_persist_stall_seconds_total`
            //     never incremented).
            //
            //     v0.8.2: drop the count-based path entirely. The genuine
            //     saturation signal is "max wait ≥ 1 s in the last 5 s
            //     window". Brief 500-999 ms waits under concurrency are
            //     normal load-shedding via the bounded channel and don't
            //     warrant rejecting writes; only a producer that actually
            //     stalled past 1 s indicates the channel was full long
            //     enough that more producers would wait too. 2-tick
            //     gating preserved — 10 s of sustained ≥1 s waits is the
            //     real ARM trigger.
            let depth_pressure = check_persist_saturated(&state, persist_queue_critical_pct);
            let (bp_count, bp_max_ms) = pms_core::back_pressure::drain();
            let tick_signal = bp_max_ms >= 1000;
            if tick_signal {
                producer_signal_consecutive = producer_signal_consecutive.saturating_add(1);
                tracing::info!(
                    target = "read_only_guard",
                    bp_count,
                    bp_max_ms,
                    consecutive = producer_signal_consecutive,
                    "Producer-side ≥1s stall tick observed"
                );
            } else {
                producer_signal_consecutive = 0;
            }
            let producer_signal_pressure = producer_signal_consecutive >= 2;
            let persist_pressure = depth_pressure || producer_signal_pressure;

            // ─── 5. Decide ──────────────────────────────────────────
            let any_pressure = mem_pressure || disk_pressure || rocks_pressure || persist_pressure;
            let new_reason = if mem_pressure {
                ReadOnlyReason::Memory
            } else if disk_pressure {
                ReadOnlyReason::Disk
            } else if rocks_pressure {
                ReadOnlyReason::RocksDb
            } else if persist_pressure {
                ReadOnlyReason::PersistQueue
            } else {
                ReadOnlyReason::None
            };

            let was_armed = state.read_only.is_armed();
            let cur_reason = state.read_only.reason();

            if any_pressure {
                under_count = 0;
                over_count = over_count.saturating_add(1);

                // Fast-arm on PersistQueue: producer-side back-pressure
                // hits the wall in seconds, so we accept the slightly
                // higher false-positive risk in exchange for closing
                // the disarm→re-arm window observed on testnet
                // 2026-05-02 (v0.7.27 deployed but bursts still
                // produced 20 s blocks during the 10 s arm latency).
                let arm_threshold = if new_reason == ReadOnlyReason::PersistQueue {
                    ARM_TICKS_PERSIST
                } else {
                    ARM_TICKS_DEFAULT
                };

                if !was_armed && over_count >= arm_threshold {
                    state.read_only.arm(new_reason);
                    crate::metrics::ENGINE_READ_ONLY.set(1);
                    armed_at = Some(std::time::Instant::now());
                    tracing::warn!(
                        target = "read_only_guard",
                        reason = new_reason.as_str(),
                        consecutive_samples = over_count,
                        arm_threshold,
                        "🛑 Engine entering READ-ONLY mode — writes will return 503"
                    );
                } else if was_armed
                    && cur_reason != ReadOnlyReason::Manual
                    && cur_reason != new_reason
                {
                    // Already armed by the watcher, but the dominant
                    // reason changed (e.g. memory cleared but disk
                    // tripped). Update so the metric / healthz / 503
                    // body reflect the live cause. Don't override a
                    // Manual arm — operator decisions take precedence.
                    state.read_only.arm(new_reason);
                    tracing::warn!(
                        target = "read_only_guard",
                        prev_reason = cur_reason.as_str(),
                        new_reason = new_reason.as_str(),
                        "Read-only reason changed"
                    );
                }
            } else {
                over_count = 0;
                if was_armed {
                    if cur_reason == ReadOnlyReason::Manual {
                        // Operator-armed: never auto-disarm.
                        under_count = 0;
                    } else {
                        under_count = under_count.saturating_add(1);
                        // Anti-flap floor (v0.7.26): even when pressure
                        // has cleared for DISARM_TICKS samples, refuse
                        // to disarm before `min_arm_duration` has
                        // elapsed since the arm. Breaks the memtable-
                        // flush cycle that previously toggled the
                        // engine in/out of read-only every 1-2 min.
                        let min_duration_elapsed = armed_at
                            .map(|t| t.elapsed() >= min_arm_duration)
                            .unwrap_or(true);
                        if under_count >= DISARM_TICKS && min_duration_elapsed {
                            let prev = state.read_only.disarm();
                            crate::metrics::ENGINE_READ_ONLY.set(0);
                            under_count = 0;
                            let armed_for_secs =
                                armed_at.map(|t| t.elapsed().as_secs()).unwrap_or(0);
                            armed_at = None;
                            tracing::info!(
                                target = "read_only_guard",
                                prev_reason = prev.as_str(),
                                consecutive_samples = DISARM_TICKS,
                                armed_for_secs,
                                "✅ Engine exiting READ-ONLY mode — writes accepted again"
                            );
                        } else if under_count >= DISARM_TICKS {
                            // Pressure has cleared but the min-arm
                            // floor hasn't elapsed yet — log at debug
                            // so an operator can see the floor at
                            // work without spamming warn.
                            let armed_for_secs =
                                armed_at.map(|t| t.elapsed().as_secs()).unwrap_or(0);
                            tracing::debug!(
                                target = "read_only_guard",
                                armed_for_secs,
                                min_arm_duration_secs = min_arm_duration.as_secs(),
                                "Pressure cleared but holding read-only until min-arm floor elapses"
                            );
                        }
                    }
                }
            }
        }
    });
}

/// Read cgroup memory usage as a percentage of its limit, **excluding
/// reclaimable memory** (page cache + reclaimable slabs).
///
/// Returns `None` when the cgroup interface is unavailable (non-Linux,
/// fallback paths missing) or the cgroup has no memory limit set —
/// in those cases the resource guard simply skips the memory check.
///
/// **Why subtract reclaimable** (v0.7.26): the OOM killer triggers
/// on irreclaimable memory (anonymous heap, kernel slabs that can't
/// be returned). Page cache and reclaimable slabs are released by
/// the kernel automatically under pressure. Counting them toward
/// our 90 % watermark would arm read-only on a process that is in
/// fact perfectly healthy. On the testnet engine the file cache is
/// only ~100 MiB so this is mostly future-proofing, but it's the
/// correct semantics — and matches what `docker stats` displays in
/// its memory column (which subtracts cache for the same reason).
///
/// Tries cgroup v2 first (`/sys/fs/cgroup/memory.{current,max,stat}`)
/// which is the default on Debian 12 + Docker 29.x (the production
/// target), then falls back to cgroup v1 for older hosts. v1 fallback
/// does NOT subtract reclaimable — those hosts are old enough that
/// the file format differs and the precision isn't worth the complexity.
fn read_cgroup_memory_pct() -> Option<f64> {
    // cgroup v2
    if let (Ok(cur_str), Ok(max_str)) = (
        std::fs::read_to_string("/sys/fs/cgroup/memory.current"),
        std::fs::read_to_string("/sys/fs/cgroup/memory.max"),
    ) {
        let cur: u64 = cur_str.trim().parse().ok()?;
        let max_trim = max_str.trim();
        if max_trim == "max" {
            return None;
        }
        let max: u64 = max_trim.parse().ok()?;
        if max == 0 {
            return None;
        }
        // Subtract reclaimable categories. None means we couldn't
        // read memory.stat — fall back to raw `current` rather than
        // skip the whole check (better signal than no signal).
        let reclaimable = read_cgroup_v2_reclaimable().unwrap_or(0);
        let effective = cur.saturating_sub(reclaimable);
        return Some((effective as f64 / max as f64) * 100.0);
    }

    // cgroup v1 fallback
    let cur: u64 = std::fs::read_to_string("/sys/fs/cgroup/memory/memory.usage_in_bytes")
        .ok()?
        .trim()
        .parse()
        .ok()?;
    let max: u64 = std::fs::read_to_string("/sys/fs/cgroup/memory/memory.limit_in_bytes")
        .ok()?
        .trim()
        .parse()
        .ok()?;
    // cgroup v1 reports a huge sentinel (~9.2 EB) when no memory limit
    // is set. Treat anything north of 1 EB as "no limit".
    if max == 0 || max > (1u64 << 60) {
        return None;
    }
    Some((cur as f64 / max as f64) * 100.0)
}

/// Returns `true` when ANY ledger's persist channel depth crosses
/// `threshold_pct` of its capacity (v0.7.27). Walks main + each
/// custom ledger registered in `LedgerManager`.
///
/// **Why it matters**: the persist channel is a bounded mpsc with a
/// hard cap (2 000 blocks per CoreAdapter at the time of writing).
/// When producers fill it faster than the RocksDB consumer drains,
/// `persist_tx.send().await` blocks the HTTP handler for the duration
/// of the saturation. Testnet 2026-05-01 observed up to 21 s of
/// blocking on a single block. Arming read-only proactively at 80 %
/// depth turns that into a fast 503 with `Retry-After: 30` —
/// machine-readable, SDK-handleable, and gives the consumer breathing
/// room without forcing client timeouts.
///
/// `threshold_pct` is clamped to `[0.0, 1.0]` by the caller. Returns
/// `false` when the adapter doesn't expose queue depth (mock backends,
/// tests) — better to skip the check than to arm on missing data.
fn check_persist_saturated(state: &super::state::AppState, threshold_pct: f64) -> bool {
    // Closure that decides for one (depth, capacity) pair. Returns
    // false when capacity is 0 (uninitialised / unbounded backend).
    let saturated = |depth: usize, capacity: usize| -> bool {
        capacity > 0 && (depth as f64 / capacity as f64) >= threshold_pct
    };

    if let Some((depth, capacity)) = state.srv.adapter_arc().persist_queue_depth() {
        if saturated(depth, capacity) {
            return true;
        }
    }

    if let Some(ref mgr) = state.ledger_mgr {
        for lid in mgr.list_ids() {
            if lid == state.ledger_id {
                continue;
            }
            let Some(instance) = mgr.get(&lid) else {
                continue;
            };
            if let Some((depth, capacity)) = instance.adapter.persist_queue_depth() {
                if saturated(depth, capacity) {
                    return true;
                }
            }
        }
    }

    false
}

/// Sum the reclaimable memory categories from
/// `/sys/fs/cgroup/memory.stat` (cgroup v2) — page cache + reclaimable
/// slabs. Returns `None` when the file is unreadable or unparseable.
///
/// Only `file` (page cache) and `slab_reclaimable` are counted as
/// reclaimable. Anonymous (`anon`), kernel stacks, page tables, and
/// `slab_unreclaimable` all stay in the irreclaimable footprint
/// because they can't be evicted under memory pressure.
fn read_cgroup_v2_reclaimable() -> Option<u64> {
    let s = std::fs::read_to_string("/sys/fs/cgroup/memory.stat").ok()?;
    let mut file: u64 = 0;
    let mut slab_reclaimable: u64 = 0;
    for line in s.lines() {
        let mut parts = line.split_whitespace();
        let key = match parts.next() {
            Some(k) => k,
            None => continue,
        };
        let val: u64 = match parts.next().and_then(|v| v.parse().ok()) {
            Some(v) => v,
            None => continue,
        };
        match key {
            "file" => file = val,
            "slab_reclaimable" => slab_reclaimable = val,
            _ => {}
        }
    }
    Some(file + slab_reclaimable)
}

/// Spawns a background task to backfill missing `activity_items` entries.
///
/// Runs once at startup (after a 30s stabilization delay) to ensure 100%
/// fast-path coverage for activity/history queries. Without pre-computed
/// `activity_items`, ~30% of blocks fall back to block fetch + classification
/// (10-50ms instead of 1-2ms per page).
///
/// Enabled via `rocks.auto_reindex_activity_items = true` (default: true).
/// Idempotent — safe to run on every restart.
pub fn spawn_activity_backfill_task(state: AppState) {
    if !state.settings.rocks.auto_reindex_activity_items {
        return;
    }

    let store = state.store.clone();
    let ledger_id = state.ledger_id.clone();

    tokio::spawn(async move {
        // Wait for system stabilization before background work
        tokio::time::sleep(Duration::from_secs(30)).await;

        tracing::info!(
            ledger = %ledger_id,
            "Starting activity_items backfill (background)..."
        );

        // Run the reindex in a blocking task to avoid stalling the async runtime
        let store_bg = store.clone();
        let lid = ledger_id.clone();
        let result =
            tokio::task::spawn_blocking(move || store_bg.reindex_all_activity_items()).await;

        match result {
            Ok(Ok(stats)) => {
                if stats.indexed > 0 {
                    tracing::info!(
                        ledger = %ledger_id,
                        indexed = stats.indexed,
                        skipped_encrypted = stats.skipped_encrypted,
                        total = stats.total_blocks,
                        "Activity items backfill complete"
                    );
                } else {
                    tracing::info!(
                        ledger = %ledger_id,
                        "Activity items: all blocks already indexed"
                    );
                }
            }
            Ok(Err(e)) => {
                tracing::error!(
                    ledger = %lid,
                    error = %e,
                    "Activity items backfill failed"
                );
            }
            Err(e) => {
                tracing::error!(
                    ledger = %lid,
                    error = %e,
                    "Activity items backfill task panicked"
                );
            }
        }
    });
}

/// Tâche de **règlement des réserves de sponsorisation** (protocole 2.9 §5.4).
///
/// La consommation du gaz sponsorisé n'est qu'un compteur — la brûler par
/// transaction ferait de l'adresse de réserve un point chaud UTXO où deux
/// transactions concurrentes du même token se disputeraient le même output.
/// Cette tâche solde périodiquement la dette accumulée en UN bloc par asset,
/// exactement comme `spawn_fee_distributor_task` règle le `FeePool`.
///
/// Sans elle, `déposé − réglé` s'éloignerait du solde on-chain de la réserve :
/// l'invariant I1 de la spec ne tiendrait plus.
pub fn spawn_sponsor_settlement_task(state: AppState) {
    let interval_sec = state.settings.fees.sponsor_settle_interval_sec;
    if interval_sec == 0 {
        return;
    }
    tokio::spawn(async move {
        tracing::info!("⛽ Sponsor settlement service started (interval: {interval_sec}s)");
        let mut interval = tokio::time::interval(Duration::from_secs(interval_sec));
        interval.tick().await; // consomme le tick immédiat

        loop {
            interval.tick().await;

            // OBLIGATOIRE : cette tâche PRODUIT des blocs. Le middleware HTTP ne
            // protège que les routes ; une boucle de fond le contournerait et
            // continuerait à écrire pendant que le moteur est sous pression.
            // La dette n'est pas perdue — elle sera soldée au prochain tick clair.
            if state.read_only.is_armed() {
                tracing::debug!(
                    target = "sponsor_settlement",
                    reason = state.read_only.reason().as_str(),
                    "skipping sponsor settlement: engine is read-only"
                );
                continue;
            }

            if let Err(e) = settle_sponsor_pools(&state).await {
                tracing::warn!(
                    target = "sponsor_settlement",
                    "settlement round failed: {e}"
                );
            }
        }
    });
}

/// Un tour de règlement : un bloc `SponsorSettle` par asset ayant une dette.
async fn settle_sponsor_pools(state: &AppState) -> anyhow::Result<()> {
    use pms_storage::SponsorPoolStorage;
    use pms_types::{PlainPayload, TxInput, TxOutput};
    use rust_decimal::Decimal;

    let pools = state.store.list_sponsor_pools()?;
    let adapter = state.srv.adapter_arc();

    for pool in pools {
        let debt = pool.settleable();
        if debt <= Decimal::ZERO {
            continue;
        }
        let reserve = pms_types::sponsor_pool_address(&pool.asset_id);
        let utxos = adapter.utxos_by_address(&reserve).await;

        // Sélection largest-first jusqu'à couvrir la dette.
        let mut sorted: Vec<_> = utxos
            .into_iter()
            .filter(|(_, o)| o.asset_id.is_none())
            .filter_map(|(id, o)| Decimal::from_str_exact(&o.amount).ok().map(|v| (id, v)))
            .collect();
        sorted.sort_by(|a, b| b.1.cmp(&a.1));

        let mut inputs = Vec::new();
        let mut selected = Decimal::ZERO;
        for (id, amount) in sorted {
            inputs.push(TxInput { out: id });
            selected += amount;
            if selected >= debt {
                break;
            }
        }
        if selected < debt {
            // La réserve on-chain ne couvre pas la dette comptable. C'est une
            // VIOLATION de l'invariant I1, pas un cas nominal : on alerte fort
            // et on passe, plutôt que de forger un bloc qui serait rejeté.
            tracing::error!(
                target = "sponsor_settlement",
                asset_id = %pool.asset_id,
                "INVARIANT I1 VIOLÉ : réserve on-chain {selected} < dette {debt}"
            );
            continue;
        }

        let change = selected - debt;
        let mut outputs = Vec::new();
        if change > Decimal::ZERO {
            outputs.push(TxOutput::new(reserve.clone(), change.to_string(), None));
        }

        let payload = PlainPayload::SponsorSettle {
            asset_id: pool.asset_id.clone(),
            inputs,
            outputs,
        };
        match crate::api_fn::market::forge_persist_plain(state, payload, "SponsorSettle").await {
            Ok(block_id) => tracing::info!(
                target = "sponsor_settlement",
                "⛽ {} : {debt} PMS brûlés depuis la réserve (block {block_id})",
                pool.asset_id
            ),
            Err(e) => tracing::warn!(
                target = "sponsor_settlement",
                "{} : règlement rejeté — {}",
                pool.asset_id,
                e.internal_detail()
            ),
        }
    }
    Ok(())
}

/// Période de la tâche de versement des récompenses aux détenteurs (0.40.0
/// B3e).
pub const HOLDER_REWARD_PAYOUT_SECS: u64 = 30;

/// Plus de blocs de versement forgés par ledger et par passage : la file se
/// vide en plusieurs passages, sans monopoliser le Coordinator.
pub const MAX_HOLDER_REWARD_PAYOUTS_PER_TICK: usize = 16;

/// Un versement forgé par [`holder_reward_payout_tick`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HolderRewardPayoutDone {
    /// Ledger du versement.
    pub ledger_id: String,
    /// Actif versé (`None` = PMS natif).
    pub asset_id: Option<String>,
    /// Premier jour de la période réglée.
    pub start_day: u64,
    /// Nombre de lignes.
    pub lines: usize,
    /// Bloc du versement.
    pub block_id: String,
}

/// Spawns la tâche de **versement des récompenses aux détenteurs** (0.40.0
/// B3e) : à chaque passage, sur chaque ledger, forge des blocs
/// `HolderRewardPayout` pour les dus des périodes clôturées (au plus 250 lignes
/// d'une même période par bloc). Coordinator seulement.
///
/// CRITICAL: produit des blocs → check `read_only.is_armed()` à chaque passage.
pub fn spawn_holder_reward_payout_task(state: AppState) {
    if !state.is_coordinator() {
        return;
    }
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(HOLDER_REWARD_PAYOUT_SECS));
        loop {
            interval.tick().await;
            if state.read_only.is_armed() {
                tracing::debug!(
                    target: "pms_holder_rewards",
                    reason = state.read_only.reason().as_str(),
                    "skipping holder reward payouts: engine is read-only"
                );
                continue;
            }
            holder_reward_payout_tick(&state, pms_utils::ts_ms()).await;
        }
    });
}

/// Un passage de [`spawn_holder_reward_payout_task`] à l'instant `now_ms` :
/// verse ce qui est dû sur chaque ledger. `pub` pour être testable sans
/// attendre le tick. Ne fait rien quand le moteur est en lecture seule.
///
/// - Le consensus revérifie chaque ligne contre les dus : la tâche ne choisit
///   aucun montant.
/// - **PMS natif** (ledger main seulement) : le montant du lot est réservé
///   dans le budget d'émission partagé (`EmissionGate`, voie
///   `HolderReward`) AVANT de forger, et relâché si le bloc n'est pas inscrit.
///   Budget épuisé : rien n'est versé, les dus attendent la période
///   d'émission suivante.
/// - Un lot refusé (budget épuisé, gel concurrent, `max_supply` atteint…)
///   reste dû et réessaie au prochain passage ; la tâche passe aux autres
///   périodes du ledger — un budget natif épuisé ne bloque pas les actifs
///   custom.
pub async fn holder_reward_payout_tick(state: &AppState, now_ms: u64) -> Vec<HolderRewardPayoutDone> {
    if state.read_only.is_armed() {
        return Vec::new();
    }
    let mut done = Vec::new();
    for st in ledger_targets(state) {
        let adapter = st.srv.adapter_arc();
        // Dernière période que ce passage n'a pas pu verser : on reprend après
        // elle (les dus sont triés par actif puis période).
        let mut after: Option<(Option<String>, u64)> = None;
        for _ in 0..MAX_HOLDER_REWARD_PAYOUTS_PER_TICK {
            let Some((asset_id, start_day, lines)) =
                adapter.holder_reward_payable(pms_types::MAX_HOLDER_REWARD_PAYOUT_LINES, after.as_ref())
            else {
                break;
            };
            let reserved = match &asset_id {
                Some(_) => rust_decimal::Decimal::ZERO,
                None => match reserve_native_payout(&st, &lines, now_ms).await {
                    Ok(amount) => amount,
                    Err(reason) => {
                        tracing::warn!(target: "pms_holder_rewards", ledger = %st.ledger_id, start_day, "native payout not reserved: {reason}");
                        after = Some((None, start_day));
                        continue;
                    }
                },
            };
            let count = lines.len();
            let payload = pms_types::PlainPayload::HolderRewardPayout { asset_id: asset_id.clone(), start_day, lines };
            match crate::api_fn::market::forge_persist_plain(&st, payload, "holder reward payout").await {
                Ok(block_id) => {
                    tracing::info!(target: "pms_holder_rewards", ledger = %st.ledger_id, asset_id = ?asset_id, start_day, lines = count, block_id = %block_id, "holder rewards paid");
                    done.push(HolderRewardPayoutDone { ledger_id: st.ledger_id.clone(), asset_id, start_day, lines: count, block_id });
                }
                Err(e) => {
                    if !reserved.is_zero() {
                        st.emission_gate.release(&st.store, reserved).await;
                    }
                    tracing::warn!(target: "pms_holder_rewards", ledger = %st.ledger_id, asset_id = ?asset_id, start_day, "holder reward payout refused: {e:?}");
                    after = Some((asset_id, start_day));
                }
            }
        }
    }
    done
}

/// Réserve dans le budget d'émission natif le montant d'un lot de PMS natif.
/// `Err` : rien n'est réservé (ledger custom, budget épuisé, kill-switch,
/// config illisible).
async fn reserve_native_payout(
    st: &AppState,
    lines: &[pms_types::HolderRewardPayoutLine],
    now_ms: u64,
) -> Result<rust_decimal::Decimal, String> {
    if st.ledger_id != pms_config::MAIN_LEDGER_ID {
        return Err("native holder rewards are paid on the main ledger only".into());
    }
    let mut total = rust_decimal::Decimal::ZERO;
    for l in lines {
        let amount = rust_decimal::Decimal::from_str_exact(&l.output.amount).map_err(|e| format!("amount: {e}"))?;
        total = total.checked_add(amount).ok_or("amount overflow")?;
    }
    let runtime = st.store.get_runtime_config().map_err(|e| format!("runtime config: {e}"))?;
    let params = crate::emission_mint::params_from_runtime(&st.settings, &runtime);
    let (supply, _) = st.srv.adapter_arc().circulating_supply().await;
    // Tout ou rien : pour un montant explicite, le gate réserve `total` ou
    // refuse (budget épuisé, kill-switch).
    let reservation = st
        .emission_gate
        .reserve(&st.store, now_ms, supply, params, crate::emission::Voie::HolderReward, Some(total))
        .await
        .map_err(|e| format!("{e:?}"))?;
    Ok(reservation.amount)
}
