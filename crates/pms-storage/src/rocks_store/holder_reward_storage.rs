//! Implémentation RocksDB de [`HolderRewardStorage`] (0.40.0 B3) — cf.
//! [`crate::holder_reward_store`] pour le schéma des clés.

use crate::{
    holder_reward_store::{
        CF_TRANSFER_LIMITS, CLOSURE_PREFIX, DUE_PREFIX, HolderRewardStorage, INDEX_READY_KEY, LOCK_PREFIX,
        SCHEDULE_PREFIX, holder_reward_lock_key, holder_reward_schedule_key, is_indexed_lock,
        schedule_asset_of_key,
    },
    rocks_store::store::RocksStore,
};
use anyhow::{Context, Result};
use pms_config::{HolderRewardClosure, HolderRewardDue, HolderRewardLock, HolderRewardSchedule};
use rocksdb::{Direction, IteratorMode};

impl RocksStore {
    /// Toutes les entrées `(clé, valeur)` dont la clé commence par `prefix`.
    fn holder_reward_scan(&self, prefix: &[u8]) -> Result<Vec<(Box<[u8]>, Box<[u8]>)>> {
        let cf = self.cf(CF_TRANSFER_LIMITS);
        let mut out = Vec::new();
        for item in self.db.iterator_cf(&cf, IteratorMode::From(prefix, Direction::Forward)) {
            let (k, v) = item?;
            if !k.starts_with(prefix) {
                break;
            }
            out.push((k, v));
        }
        Ok(out)
    }

    /// Valeurs JSON de l'espace `prefix` ; `what` nomme l'objet dans l'erreur.
    fn holder_reward_scan_json<T: serde::de::DeserializeOwned>(&self, prefix: u8, what: &str) -> Result<Vec<T>> {
        self.holder_reward_scan(&[prefix])?
            .into_iter()
            .map(|(_, v)| serde_json::from_slice(&v).with_context(|| format!("holder reward {what}: corrupt value")))
            .collect()
    }
}

impl HolderRewardStorage for RocksStore {
    fn holder_reward_schedule(&self, asset_id: Option<&str>) -> Result<Option<HolderRewardSchedule>> {
        let cf = self.cf(CF_TRANSFER_LIMITS);
        match self.db.get_cf(&cf, holder_reward_schedule_key(asset_id))? {
            None => Ok(None),
            Some(v) => serde_json::from_slice(&v)
                .map(Some)
                .context("holder reward schedule: corrupt value"),
        }
    }

    fn holder_reward_schedules(&self) -> Result<Vec<(Option<String>, HolderRewardSchedule)>> {
        let mut out = Vec::new();
        for (k, v) in self.holder_reward_scan(&[SCHEDULE_PREFIX])? {
            let asset = schedule_asset_of_key(&k).context("holder reward schedule: malformed key")?;
            let schedule = serde_json::from_slice(&v).context("holder reward schedule: corrupt value")?;
            out.push((asset, schedule));
        }
        Ok(out)
    }

    fn holder_reward_locks(&self) -> Result<Vec<HolderRewardLock>> {
        self.holder_reward_scan_json(LOCK_PREFIX, "lock")
    }

    fn holder_reward_dues(&self) -> Result<Vec<HolderRewardDue>> {
        self.holder_reward_scan_json(DUE_PREFIX, "due")
    }

    fn holder_reward_closures(&self) -> Result<Vec<HolderRewardClosure>> {
        self.holder_reward_scan_json(CLOSURE_PREFIX, "closure")
    }

    fn ensure_holder_reward_index(&self) -> Result<Option<usize>> {
        use crate::TransferLimitStorage;
        let cf = self.cf(CF_TRANSFER_LIMITS);
        if self.db.get_cf(&cf, INDEX_READY_KEY)?.is_some() {
            return Ok(None);
        }
        let day_start_ms = self.chain_day()?.saturating_mul(pms_config::DAY_MS);
        let mut batch = rocksdb::WriteBatch::default();
        let mut n = 0;
        for (txid, index, uv) in self.iter_all_utxos()? {
            let out = uv.into_tx_output();
            if !is_indexed_lock(&out) || out.locked_until.unwrap_or_default() < day_start_ms {
                continue;
            }
            let key = holder_reward_lock_key(&txid, index);
            if self.db.get_cf(&cf, &key)?.is_some() {
                continue; // déjà indexé par le crochet
            }
            let Ok(amount) = rust_decimal::Decimal::from_str_exact(out.amount.trim()) else {
                continue;
            };
            let lock = HolderRewardLock {
                txid,
                index,
                asset_id: out.asset_id,
                address: out.address,
                amount: amount.normalize().to_string(),
                locked_until: out.locked_until.unwrap_or_default(),
                created_day: 0,
                spent_day: None,
            };
            batch.put_cf(&cf, key, serde_json::to_vec(&lock).context("holder reward lock: encode")?);
            n += 1;
        }
        batch.put_cf(&cf, INDEX_READY_KEY, b"");
        self.db.write(batch)?;
        Ok(Some(n))
    }

    fn reset_holder_reward_index(&self) -> Result<()> {
        let cf = self.cf(CF_TRANSFER_LIMITS);
        let mut batch = rocksdb::WriteBatch::default();
        batch.delete_range_cf(&cf, [LOCK_PREFIX], [LOCK_PREFIX + 1]);
        batch.delete_cf(&cf, INDEX_READY_KEY);
        self.db.write(batch)?;
        Ok(())
    }

    fn put_holder_reward_schedule(
        &self,
        asset_id: Option<&str>,
        schedule: &HolderRewardSchedule,
    ) -> Result<()> {
        let cf = self.cf(CF_TRANSFER_LIMITS);
        let bytes = serde_json::to_vec(schedule).context("holder reward schedule: encode")?;
        self.db.put_cf(&cf, holder_reward_schedule_key(asset_id), bytes)?;
        Ok(())
    }
}
