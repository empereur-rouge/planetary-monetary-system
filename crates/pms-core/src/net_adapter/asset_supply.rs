//! Plafond d'émission d'un actif custom (`max_supply`, collatéral) sous un
//! verrou par actif, partagé par les voies qui créent un actif custom hors du
//! `Mint` classique : `CustodialMint` (protocole 2.8) et `GameSettle`
//! (0.36.0 B1).
//!
//! **Un seul verrou par actif pour toutes ces voies** : sans ça, un
//! `CustodialMint` et un `GameSettle` du même actif liraient la même
//! `circulating_supply` sous deux verrous différents, passeraient tous deux le
//! plafond et dépasseraient `max_supply` ensemble. Le verrou est pris avant la
//! lecture de la supply et tenu jusqu'à `apply_diff` par l'appelant.

use std::collections::HashMap;
use std::sync::Arc;

use pms_types::{TokenMetadata, TxOutput};
use rust_decimal::Decimal;

use crate::CoreAdapter;

impl<S> CoreAdapter<S>
where
    S: pms_storage::EngineStorage,
{
    /// Verrou de l'émission de `asset_id`, à tenir de la lecture de la supply
    /// jusqu'à `apply_diff`. Init paresseuse ; l'`Arc` est cloné hors du shard
    /// DashMap avant l'`await` (pas de deadlock de shard).
    pub(super) async fn lock_asset_supply(&self, asset_id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = match self.asset_supply_locks.get(asset_id) {
            Some(l) => l.clone(),
            None => self
                .asset_supply_locks
                .entry(asset_id.to_string())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                .clone(),
        };
        lock.lock_owned().await
    }

    /// `max_supply` et collatéral de `asset_id` pour la création de `outputs`
    /// (`minted` = montants créés par actif). À appeler sous
    /// [`Self::lock_asset_supply`]. `Err` : raison du refus, sans préfixe.
    pub(super) async fn check_asset_supply_cap(
        &self,
        asset_id: &str,
        meta: TokenMetadata,
        outputs: &[TxOutput],
        minted: &HashMap<String, Decimal>,
        now_ms: u64,
    ) -> Result<(), String> {
        let mut circulating = HashMap::new();
        let mut locked_collateral = HashMap::new();
        if meta.max_supply.is_some() || meta.collateral_address.is_some() {
            let (supply, _n) = self.utxos.circulating_supply_by_asset(Some(asset_id)).await;
            circulating.insert(asset_id.to_string(), supply);
        }
        if let Some(reserve_addr) = &meta.collateral_address {
            let reserve_utxos = self.utxos.utxos_by_address(reserve_addr).await;
            let locked = crate::validations::mint::sum_locked_collateral(
                &reserve_utxos,
                &meta.collateral_asset_id,
                now_ms,
            );
            locked_collateral.insert(asset_id.to_string(), locked);
        }
        let metadata = HashMap::from([(asset_id.to_string(), Some(meta))]);
        crate::validations::mint::validate_custom_asset_mint_amounts(
            outputs,
            minted,
            &metadata,
            &circulating,
            &locked_collateral,
        )
        .map_err(|e| e.to_string())
    }
}
