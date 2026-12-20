//! Implémentation RocksDB de [`GameSettlementStorage`] (0.36.0 B1) — cf.
//! [`crate::game_settlement_store`] pour le schéma des clés.

use crate::{
    game_settlement_store::{
        CF_TRANSFER_LIMITS, GameSettlementStorage, batch_key, decode_amount, emitted_key,
        received_key,
    },
    rocks_store::store::RocksStore,
};
use anyhow::{Result, anyhow};
use rust_decimal::Decimal;

impl RocksStore {
    /// Montant stocké sous `key` (0 si absent, erreur s'il est illisible).
    fn game_amount(&self, key: Vec<u8>, what: &str) -> Result<Decimal> {
        let cf = self.cf(CF_TRANSFER_LIMITS);
        match self.db.get_cf(&cf, key)? {
            None => Ok(Decimal::ZERO),
            Some(v) => decode_amount(&v).ok_or_else(|| anyhow!("game settlement: corrupt {what}")),
        }
    }
}

impl GameSettlementStorage for RocksStore {
    fn settled_batch(&self, service_pk: &str, batch_id: &str) -> Result<Option<String>> {
        let cf = self.cf(CF_TRANSFER_LIMITS);
        Ok(self
            .db
            .get_cf(&cf, batch_key(service_pk, batch_id))?
            .map(|v| String::from_utf8_lossy(&v).into_owned()))
    }

    fn emitted_on(&self, day: u64, asset_id: &str) -> Result<Decimal> {
        self.game_amount(emitted_key(day, asset_id), "day total")
    }

    fn received_on(&self, day: u64, asset_id: &str, identity: &str) -> Result<Decimal> {
        self.game_amount(received_key(day, asset_id, identity), "wallet total")
    }
}
