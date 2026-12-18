//! Implémentation RocksDB de [`TransferLimitStorage`] (0.35.0 A6) — cf.
//! [`crate::transfer_limit_store`] pour le schéma des clés.

use crate::{
    rocks_store::store::RocksStore,
    transfer_limit_store::{
        CF_TRANSFER_LIMITS, KEY_CHAIN_DAY, TransferLimitStorage, counter_key, decode_u32,
        decode_u64, first_seen_key,
    },
};
use anyhow::{Result, anyhow};

impl TransferLimitStorage for RocksStore {
    fn chain_day(&self) -> Result<u64> {
        let cf = self.cf(CF_TRANSFER_LIMITS);
        match self.db.get_cf(&cf, KEY_CHAIN_DAY)? {
            None => Ok(0),
            Some(v) => decode_u64(&v).ok_or_else(|| anyhow!("transfer_limits: corrupt chain day")),
        }
    }

    fn transfer_count(&self, day: u64, identity: &str) -> Result<u32> {
        let cf = self.cf(CF_TRANSFER_LIMITS);
        match self.db.get_cf(&cf, counter_key(day, identity))? {
            None => Ok(0),
            Some(v) => decode_u32(&v).ok_or_else(|| anyhow!("transfer_limits: corrupt counter")),
        }
    }

    fn first_seen_day(&self, identity: &str) -> Result<Option<u64>> {
        let cf = self.cf(CF_TRANSFER_LIMITS);
        match self.db.get_cf(&cf, first_seen_key(identity))? {
            None => Ok(None),
            Some(v) => decode_u64(&v)
                .map(Some)
                .ok_or_else(|| anyhow!("transfer_limits: corrupt first-seen day")),
        }
    }
}
