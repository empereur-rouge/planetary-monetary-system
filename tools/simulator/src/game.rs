//! Jeu Edenite côté simulateur (0.36.0 B1e) : un générateur de charge, plus
//! un moteur de jeu.
//!
//! Les règles des cubes (attributs, rareté, ids de token, formule de gain)
//! vivent dans le service `edenite-pms`, qui émet les cubes et règle les EDN
//! par lots `GameSettle`. Le simulateur :
//! 1. demande au service d'émettre des cubes pour un agent ;
//! 2. brûle ces cubes sur le moteur avec la clé de l'agent
//!    (`/l/{ledger}/v1/nft/burn-batch-simple`) ;
//! 3. déclare le bloc de burn au service, qui crédite les gains ;
//! 4. envoie les EDN reçus à d'autres agents par le moteur.
//!
//! L'amorçage du jeu (ledger, token `edenite`, politique de jeu) est celui du
//! service (`edenite-pms bootstrap`), avec le token admin de l'opérateur ; le
//! simulateur n'en a plus besoin pour jouer.

use crate::client::DagClient;
use crate::config::GameConfig;
use crate::edenite::EdeniteClient;
use crate::error::{SimError, SimResult};
use crate::types::GasPoolDepositRequest;

/// Le jeu d'un ledger : client du moteur sur ce ledger + client du service.
/// Immuable après `setup` : partagé tel quel (`Arc`) par les agents.
pub struct GameEngine {
    /// Client du moteur pointant sur le ledger du jeu (`/l/{ledger_id}/…`).
    pub game_client: DagClient,
    /// Client du service de jeu.
    pub service: EdeniteClient,
    /// Id du ledger du jeu.
    pub ledger_id: String,
    /// Actif réglé par le jeu sur ce ledger.
    pub edenite_asset_id: String,
    /// Cubes par requête d'émission au service.
    pub cubes_per_request: usize,
}

impl GameEngine {
    /// Prépare le jeu : vérifie que le service répond et que l'actif du jeu
    /// existe sur son ledger (créé par `edenite-pms bootstrap`), puis
    /// approvisionne la réserve de gaz du ledger (opération d'infrastructure,
    /// non fatale).
    pub async fn setup(client: &DagClient, config: &GameConfig) -> SimResult<Self> {
        let ledger_id = config.ledger_id.clone();
        let service = EdeniteClient::new(&config.service_url, &config.service_token)?;
        match service.healthz().await {
            Ok(true) => tracing::info!("Game service {} is healthy", service.base_url()),
            Ok(false) => {
                return Err(SimError::Other(anyhow::anyhow!(
                    "game service {} answered /healthz with an error",
                    service.base_url()
                )));
            }
            Err(e) => {
                return Err(SimError::Other(anyhow::anyhow!(
                    "game service {} unreachable: {e:#}",
                    service.base_url()
                )));
            }
        }

        let game_client = client.with_ledger(&ledger_id);
        let tokens = game_client.list_tokens().await?;
        let has_asset = tokens
            .get("tokens")
            .and_then(|t| t.as_array())
            .is_some_and(|list| {
                list.iter()
                    .any(|t| t.get("asset_id").and_then(|a| a.as_str()) == Some(config.asset_id.as_str()))
            });
        if !has_asset {
            return Err(SimError::Other(anyhow::anyhow!(
                "asset '{}' not found on ledger '{}': run `edenite-pms bootstrap` first",
                config.asset_id,
                ledger_id
            )));
        }

        if let Some(deposit) = config.gas_pool_deposit.as_deref() {
            match client
                .deposit_gas(&GasPoolDepositRequest {
                    ledger_id: ledger_id.clone(),
                    amount: deposit.to_string(),
                })
                .await
            {
                Ok(resp) => tracing::info!(
                    "Gas pool of '{}' funded: {} PMS (new balance: {})",
                    ledger_id,
                    deposit,
                    resp.new_balance.as_deref().unwrap_or("?")
                ),
                Err(e) => tracing::warn!("Gas pool deposit failed (non-fatal): {:#}", e),
            }
        }

        Ok(Self {
            game_client,
            service,
            ledger_id,
            edenite_asset_id: config.asset_id.clone(),
            cubes_per_request: config.cubes_per_request.max(1),
        })
    }

    /// Émet `count` cubes pour `player` par le service, en requêtes d'au plus
    /// `cubes_per_request`. Rend les ids émis ; s'arrête à la première
    /// requête refusée (quota du joueur, moteur injoignable) et la renvoie.
    pub async fn mint_cubes(&self, player: &str, count: usize) -> (Vec<String>, Option<SimError>) {
        let mut ids = Vec::with_capacity(count);
        let mut left = count;
        while left > 0 {
            let n = left.min(self.cubes_per_request);
            match self.service.mint_cubes(player, n).await {
                Ok(resp) => {
                    let got = resp.minted.len();
                    ids.extend(resp.minted.into_iter().map(|c| c.token_id));
                    left -= n;
                    if got < n {
                        // Émissions refusées par le moteur : ne pas insister ce tour-ci.
                        break;
                    }
                }
                Err(e) => return (ids, Some(e)),
            }
        }
        (ids, None)
    }
}
