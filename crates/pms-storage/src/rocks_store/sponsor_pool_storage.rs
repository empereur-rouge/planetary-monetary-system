//! Implémentation RocksDB de [`SponsorPoolStorage`] (protocole 2.9).
//!
//! ## Schéma du Column Family
//! - `sponsor_pools` : `asset_id` → JSON sérialisé de [`SponsorPool`]
//!
//! Les mutations de solde du chemin chaud ne passent PAS ici : elles sont
//! écrites dans le `WriteBatch` du bloc qui les cause, pour que le débit ne
//! puisse pas survivre au rejet du bloc.

use crate::{SponsorPoolStorage, rocks_store::store::RocksStore};
use anyhow::Result;
use pms_types_economics::SponsorPool;

impl SponsorPoolStorage for RocksStore {
    fn get_sponsor_pool(&self, asset_id: &str) -> Result<Option<SponsorPool>> {
        let cf = self.cf("sponsor_pools");
        match self.db.get_cf(&cf, asset_id.as_bytes())? {
            Some(v) => Ok(Some(serde_json::from_slice(&v)?)),
            None => Ok(None),
        }
    }

    fn put_sponsor_pool(&self, pool: &SponsorPool) -> Result<()> {
        let cf = self.cf("sponsor_pools");
        let json = serde_json::to_vec(pool)?;
        self.db.put_cf(&cf, pool.asset_id.as_bytes(), &json)?;
        Ok(())
    }

    fn list_sponsor_pools(&self) -> Result<Vec<SponsorPool>> {
        let cf = self.cf("sponsor_pools");
        let mut pools = Vec::new();
        for item in self.db.iterator_cf(&cf, rocksdb::IteratorMode::Start) {
            let (_k, v) = item?;
            // Une entrée illisible (schéma futur, corruption) est ignorée plutôt
            // que de faire échouer tout l'audit : `list` sert la proof-of-reserves
            // et le monitoring, jamais une décision de dépense.
            match serde_json::from_slice::<SponsorPool>(&v) {
                Ok(p) => pools.push(p),
                Err(e) => tracing::warn!("sponsor_pools: entrée illisible ignorée: {e}"),
            }
        }
        Ok(pools)
    }
}
