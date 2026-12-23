//! Implémentation RocksDB de [`HolderRewardStorage`] (0.40.0 B3) — cf.
//! [`crate::holder_reward_store`] pour le schéma des clés.

use crate::{
    holder_reward_store::{CF_TRANSFER_LIMITS, HolderRewardStorage, holder_reward_schedule_key},
    rocks_store::store::RocksStore,
};
use anyhow::{Context, Result};
use pms_config::HolderRewardSchedule;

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
