use crate::compliance_store::ComplianceStorage;
use crate::rocks_store::store::RocksStore;
use anyhow::Result;
use rocksdb::BoundColumnFamily;
use serde::{Deserialize, Serialize};
use pms_types::address_identity;
use std::sync::Arc;
use std::sync::atomic::Ordering;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrozenEntry {
    pub address: String,
    pub block_id: String,
    pub reason: String,
    pub frozen_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComplianceLogEntry {
    pub action: String,
    pub block_id: String,
    pub target_address: Option<String>,
    pub details: serde_json::Value,
    pub timestamp_ms: i64,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

impl RocksStore {
    fn cf_compliance_frozen(&self) -> Arc<BoundColumnFamily<'_>> {
        self.cf("compliance_frozen")
    }

    fn cf_compliance_log(&self) -> Arc<BoundColumnFamily<'_>> {
        self.cf("compliance_log")
    }

    /// Is the **identity** of `address` frozen? Every form of one key (bech32m,
    /// pubkey hex) answers the same (0.38.0 B7c). In-memory, no RocksDB I/O.
    pub fn is_frozen(&self, address: &str) -> Result<bool> {
        if self.frozen_count.load(Ordering::Acquire) == 0 {
            return Ok(false);
        }
        Ok(self.frozen_set.contains_key(&address_identity(address)))
    }

    /// The freeze of `address`'s identity, whatever form it was recorded under.
    pub fn get_freeze_entry(&self, address: &str) -> Result<Option<FrozenEntry>> {
        let stored = self
            .frozen_set
            .get(&address_identity(address))
            .and_then(|forms| forms.first().cloned())
            .unwrap_or_else(|| address.to_string());
        let cf = self.cf_compliance_frozen();
        if let Some(val) = self.db.get_cf(&cf, stored.as_bytes())? {
            let entry: FrozenEntry = serde_json::from_slice(&val)?;
            Ok(Some(entry))
        } else {
            Ok(None)
        }
    }

    /// Freezes `address`'s **identity**; refused if it is already frozen
    /// under any form.
    pub fn freeze_address(&self, address: &str, block_id: &str, reason: &str) -> Result<()> {
        {
            let dashmap::mapref::entry::Entry::Vacant(slot) =
                self.frozen_set.entry(address_identity(address))
            else {
                anyhow::bail!("address already frozen: {}", address);
            };
            let entry = FrozenEntry {
                address: address.to_string(),
                block_id: block_id.to_string(),
                reason: reason.to_string(),
                frozen_at_ms: now_ms(),
            };
            let cf = self.cf_compliance_frozen();
            self.db.put_cf(&cf, address.as_bytes(), serde_json::to_vec(&entry)?)?;
            // Keep in-memory cache in sync
            slot.insert(vec![address.to_string()]);
        }
        self.frozen_count.fetch_add(1, Ordering::Release);
        self.log_compliance_action(
            "freeze",
            block_id,
            Some(address),
            &serde_json::json!({ "reason": reason }),
        )?;
        Ok(())
    }

    /// Unfreezes `address`'s **identity**: every form it was frozen under.
    pub fn unfreeze_address(&self, address: &str) -> Result<()> {
        let id = address_identity(address);
        let Some(forms) = self.frozen_set.get(&id).map(|f| f.clone()) else {
            anyhow::bail!("address is not frozen: {}", address);
        };
        let cf = self.cf_compliance_frozen();
        for form in &forms {
            self.db.delete_cf(&cf, form.as_bytes())?;
        }
        // Keep in-memory cache in sync
        if self.frozen_set.remove(&id).is_some() {
            self.frozen_count.fetch_sub(1, Ordering::Release);
        }
        Ok(())
    }

    pub fn list_frozen(&self) -> Result<Vec<FrozenEntry>> {
        let cf = self.cf_compliance_frozen();
        let mut entries = Vec::new();
        let iter = self.db.iterator_cf(&cf, rocksdb::IteratorMode::Start);
        for kv in iter {
            let (_, val) = kv?;
            let entry: FrozenEntry = serde_json::from_slice(&val)?;
            entries.push(entry);
        }
        Ok(entries)
    }

    pub fn log_compliance_action(
        &self,
        action: &str,
        block_id: &str,
        target_address: Option<&str>,
        details: &serde_json::Value,
    ) -> Result<()> {
        let entry = ComplianceLogEntry {
            action: action.to_string(),
            block_id: block_id.to_string(),
            target_address: target_address.map(|s| s.to_string()),
            details: details.clone(),
            timestamp_ms: now_ms(),
        };
        let cf = self.cf_compliance_log();
        let json = serde_json::to_vec(&entry)?;
        self.db.put_cf(&cf, block_id.as_bytes(), json)?;
        Ok(())
    }

    pub fn list_compliance_log(&self) -> Result<Vec<ComplianceLogEntry>> {
        let cf = self.cf_compliance_log();
        let mut entries = Vec::new();
        let iter = self.db.iterator_cf(&cf, rocksdb::IteratorMode::Start);
        for kv in iter {
            let (_, val) = kv?;
            let entry: ComplianceLogEntry = serde_json::from_slice(&val)?;
            entries.push(entry);
        }
        Ok(entries)
    }
}

impl ComplianceStorage for RocksStore {
    fn is_frozen(&self, address: &str) -> Result<bool> {
        RocksStore::is_frozen(self, address)
    }
    fn freeze_address(&self, address: &str, block_id: &str, reason: &str) -> Result<()> {
        RocksStore::freeze_address(self, address, block_id, reason)
    }
    fn unfreeze_address(&self, address: &str) -> Result<()> {
        RocksStore::unfreeze_address(self, address)
    }
    fn list_frozen(&self) -> Result<Vec<FrozenEntry>> {
        RocksStore::list_frozen(self)
    }
    fn get_freeze_entry(&self, address: &str) -> Result<Option<FrozenEntry>> {
        RocksStore::get_freeze_entry(self, address)
    }
    fn log_compliance_action(
        &self,
        action: &str,
        block_id: &str,
        target_address: Option<&str>,
        details: &serde_json::Value,
    ) -> Result<()> {
        RocksStore::log_compliance_action(self, action, block_id, target_address, details)
    }
    fn list_compliance_log(&self) -> Result<Vec<ComplianceLogEntry>> {
        RocksStore::list_compliance_log(self)
    }
}
