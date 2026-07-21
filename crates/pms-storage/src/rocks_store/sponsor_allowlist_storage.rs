//! Implémentation RocksDB de [`SponsorAllowlistStorage`] (protocole 2.9 P4b).

use crate::{
    rocks_store::store::RocksStore,
    sponsor_allowlist_store::{SponsorAllowlistStorage, allowlist_key, allowlist_prefix},
};
use anyhow::Result;

impl SponsorAllowlistStorage for RocksStore {
    fn is_sponsor_allowed(&self, asset_id: &str, identity: &str) -> Result<bool> {
        let cf = self.cf("sponsor_allowlist");
        Ok(self
            .db
            .get_cf(&cf, allowlist_key(asset_id, identity))?
            .is_some())
    }

    fn set_sponsor_allowed(&self, asset_id: &str, identity: &str, allowed: bool) -> Result<()> {
        let cf = self.cf("sponsor_allowlist");
        let key = allowlist_key(asset_id, identity);
        if allowed {
            self.db.put_cf(&cf, key, b"")?;
        } else {
            self.db.delete_cf(&cf, key)?;
        }
        Ok(())
    }

    fn list_sponsor_allowed(&self, asset_id: &str) -> Result<Vec<String>> {
        let cf = self.cf("sponsor_allowlist");
        let prefix = allowlist_prefix(asset_id);
        let mut out = Vec::new();
        // Scan préfixé : `IteratorMode::From` positionne au premier `asset_id\0…`
        // puis on s'arrête dès que la clé sort du préfixe. Sans cette sortie
        // explicite, l'itérateur continuerait sur les assets suivants — un token
        // « eden » listerait les inscrits de « edenite ».
        let iter = self.db.iterator_cf(
            &cf,
            rocksdb::IteratorMode::From(&prefix, rocksdb::Direction::Forward),
        );
        for item in iter {
            let (k, _v) = item?;
            if !k.starts_with(&prefix) {
                break;
            }
            match std::str::from_utf8(&k[prefix.len()..]) {
                Ok(identity) => out.push(identity.to_string()),
                // Une clé non-UTF8 ne peut pas avoir été écrite par
                // `set_sponsor_allowed` : on l'ignore plutôt que de faire
                // échouer un listing d'audit.
                Err(e) => tracing::warn!("sponsor_allowlist: clé illisible ignorée: {e}"),
            }
        }
        Ok(out)
    }
}
