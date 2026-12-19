//! Implémentation RocksDB de [`AcceptorStorage`] (protocole 2.10 P3).

use crate::{acceptor_store::AcceptorStorage, rocks_store::store::RocksStore};
use anyhow::Result;

impl AcceptorStorage for RocksStore {
    fn is_acceptor(&self, identity: &str) -> Result<bool> {
        let cf = self.cf("acceptors");
        Ok(self.db.get_cf(&cf, identity.as_bytes())?.is_some())
    }

    fn set_acceptor(&self, identity: &str, active: bool) -> Result<()> {
        let cf = self.cf("acceptors");
        if active {
            self.db.put_cf(&cf, identity.as_bytes(), b"")?;
        } else {
            self.db.delete_cf(&cf, identity.as_bytes())?;
        }
        Ok(())
    }

    fn list_acceptors(&self) -> Result<Vec<String>> {
        let cf = self.cf("acceptors");
        let mut out = Vec::new();
        for item in self.db.iterator_cf(&cf, rocksdb::IteratorMode::Start) {
            let (k, _v) = item?;
            match std::str::from_utf8(&k) {
                Ok(identity) => out.push(identity.to_string()),
                // Une clé non-UTF8 ne peut pas venir de `set_acceptor` : on
                // l'ignore plutôt que de faire échouer un listing d'audit.
                Err(e) => tracing::warn!("acceptors: clé illisible ignorée: {e}"),
            }
        }
        Ok(out)
    }
}
