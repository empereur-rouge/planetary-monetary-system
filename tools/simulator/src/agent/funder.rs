use crate::client::DagClient;
use crate::error::SimResult;
use crate::game::GameEngine;
use crate::metrics::MetricEvent;
use crate::types::{
    SendSimpleRequest, WalletInfo,
};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::{mpsc, Semaphore};

/// Default max concurrent API calls during bootstrap. Overridden via
/// `[simulation].bootstrap_concurrency` — see `Funder::with_concurrency`.
pub const DEFAULT_BOOTSTRAP_CONCURRENCY: usize = 128;

/// Bootstrap funder: coordinator-based PMS distribution + optional cube NFT minting.
///
/// Flow:
/// 1. Faucet a large sum to the coordinator wallet
/// 2. Coordinator sends `faucet_amount` PMS to each agent via send_simple
/// 3. Optionally mint cube NFTs for game-enabled agents
pub struct Funder {
    concurrency: usize,
}

impl Funder {
    pub fn new() -> Self {
        Self {
            concurrency: DEFAULT_BOOTSTRAP_CONCURRENCY,
        }
    }

    /// Build a funder with a custom concurrency cap. At 1000+ agents
    /// the default 128 boots in ~90 s; lower values keep the gateway
    /// rate-limiter happy if it's tightly tuned, higher values shave
    /// boot time when the gateway can absorb the storm.
    pub fn with_concurrency(concurrency: usize) -> Self {
        Self {
            concurrency: concurrency.max(1),
        }
    }

    /// Fund all agents via coordinator distribution, then mint cube NFTs in parallel.
    /// Returns a map of agent_name → Vec<cube_token_id>.
    pub async fn fund_all_with_cubes(
        &self,
        client: &DagClient,
        agents: &[(String, WalletInfo, usize)], // (name, wallet, cubes_per_agent)
        faucet_amount: &str,
        metrics_tx: &mpsc::Sender<MetricEvent>,
        game_engine: Option<&Arc<GameEngine>>,
        coordinator_wallet: &WalletInfo,
    ) -> SimResult<HashMap<String, Vec<String>>> {
        let per_agent: f64 = faucet_amount.parse().unwrap_or(50.0);
        // Faucet enough for all agents + buffer for fees and future refuels
        let total_needed = per_agent * agents.len() as f64 * 3.0; // 3x buffer
        let total_str = format!("{:.2}", total_needed);

        // ── Phase 1a: Faucet to coordinator wallet ──
        tracing::info!(
            "Phase 1/2: Fauceting {} PMS to coordinator ({} agents × {} PMS × 3x buffer)...",
            total_str,
            agents.len(),
            faucet_amount
        );
        // Depuis 0.35.0 le faucet n'existe qu'en mode réseau `dev`, hors profil
        // `closed_loop` (403 + code 3075 sinon). Sur testnet / mainnet le
        // coordinateur finance les agents sur son solde existant (frais +
        // émission de base budgétée) — c'est le chemin réel d'une monnaie en
        // boucle fermée. Toute autre erreur reste fatale.
        match client.faucet(&coordinator_wallet.address, &total_str).await {
            Ok(faucet_resp) => {
                let block_id = faucet_resp.data.block_id.unwrap_or_default();
                tracing::info!(
                    "[coordinator] Faucet {} PMS → block {}",
                    total_str,
                    &block_id[..16.min(block_id.len())]
                );
            }
            Err(crate::error::SimError::ServerError { status: 403, message })
                if message.contains("3075") =>
            {
                tracing::warn!(
                    "[coordinator] faucet unavailable on this network (code 3075) — \
                     funding agents from the coordinator's existing balance"
                );
            }
            Err(e) => return Err(e),
        }

        // ── Phase 1b: Coordinator distributes to each agent via send_simple ──
        tracing::info!(
            "Phase 1/2: Coordinator distributing {} PMS to {} agents ({}x concurrent)...",
            faucet_amount,
            agents.len(),
            self.concurrency
        );
        let sem = Arc::new(Semaphore::new(self.concurrency));
        let progress = Arc::new(AtomicUsize::new(0));
        let total_agents = agents.len();
        let mut send_tasks = Vec::with_capacity(agents.len());
        let log_per_n_agents = total_agents.max(100) / 20; // ~5% steps, min 5

        for (name, wallet, _) in agents {
            let client = client.clone();
            let to_addr = wallet.address.clone();
            let amount = faucet_amount.to_string();
            let name = name.clone();
            let metrics_tx = metrics_tx.clone();
            let sem = sem.clone();
            let coord_key = coordinator_wallet.private_key_b64.clone();
            let progress = progress.clone();

            send_tasks.push(tokio::spawn(async move {
                let _permit = sem.acquire().await.unwrap();
                let resp = client.send_simple(&SendSimpleRequest {
                    private_key_b64: coord_key,
                    to: to_addr.clone(),
                    amount: amount.clone(),
                    asset_id: None,
                }).await?;
                let block_id = resp.data.block_id.unwrap_or_default();
                let done = progress.fetch_add(1, Ordering::Relaxed) + 1;
                // Emit per-agent log line only at small fleet sizes
                // (otherwise a 1000-agent fleet floods the log with
                // redundant lines). Bigger fleets get coarse progress
                // milestones every ~5%.
                if total_agents <= 200 {
                    tracing::info!(
                        "[coordinator → {}] Sent {} PMS (block {})",
                        name,
                        amount,
                        &block_id[..16.min(block_id.len())]
                    );
                } else if done % log_per_n_agents == 0 || done == total_agents {
                    tracing::info!(
                        "Coordinator funding progress: {}/{} ({:.0}%)",
                        done,
                        total_agents,
                        (done as f64 / total_agents as f64) * 100.0
                    );
                }
                let _ = metrics_tx.try_send(MetricEvent::AgentFunded {
                    agent_name: name,
                    amount,
                });
                Ok::<_, crate::error::SimError>(())
            }));
        }

        // Await all send tasks
        let mut send_errors = 0usize;
        for task in send_tasks {
            match task.await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    tracing::warn!("Coordinator send error: {:#}", e);
                    send_errors += 1;
                }
                Err(e) => {
                    tracing::warn!("Coordinator send task panic: {:#}", e);
                    send_errors += 1;
                }
            }
        }
        if send_errors > 0 {
            tracing::warn!("{} coordinator send errors (continuing with cube minting)", send_errors);
        }

        // ── Phase 2: cubes émis par le service de jeu (0.36.0 B1e) ──
        // Le service tire les attributs, la rareté et l'id ; il signe le mint
        // de sa clé (propriétaire du ledger du jeu). Concurrence bornée par
        // agent, requêtes d'au plus `cubes_per_request` cubes.
        let cube_map = if let Some(engine) = game_engine {
            let players: Vec<(String, String, usize)> = agents
                .iter()
                .filter(|(_, _, n)| *n > 0)
                .map(|(name, wallet, n)| (name.clone(), wallet.address.clone(), *n))
                .collect();
            let total: usize = players.iter().map(|(_, _, n)| n).sum();
            tracing::info!(
                "Phase 2/2: minting {} cubes for {} agents through the game service ({}x concurrent)...",
                total,
                players.len(),
                self.concurrency
            );
            let sem = Arc::new(Semaphore::new(self.concurrency));
            let mut tasks = Vec::with_capacity(players.len());
            for (name, address, n) in players {
                let engine = Arc::clone(engine);
                let sem = sem.clone();
                tasks.push(tokio::spawn(async move {
                    let _permit = sem.acquire().await.ok();
                    let (ids, err) = engine.mint_cubes(&address, n).await;
                    (name, ids, err)
                }));
            }
            let mut result_map: HashMap<String, Vec<String>> = HashMap::new();
            let (mut ok, mut failed) = (0usize, 0usize);
            for task in tasks {
                match task.await {
                    Ok((name, ids, err)) => {
                        if let Some(e) = err {
                            tracing::warn!("[{}] cube mint through the game service stopped: {:#}", name, e);
                            failed += 1;
                        }
                        ok += ids.len();
                        result_map.entry(name).or_default().extend(ids);
                    }
                    Err(e) => {
                        tracing::warn!("Cube mint task panic: {:#}", e);
                        failed += 1;
                    }
                }
            }
            tracing::info!("Cube minting done: {} cubes, {} agents with an error", ok, failed);
            result_map
        } else {
            HashMap::new()
        };

        Ok(cube_map)
    }
}
