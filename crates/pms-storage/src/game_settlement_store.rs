//! État de consensus du règlement des gains de jeu (0.36.0 B1).
//!
//! Trois espaces de clés, logés dans le column family des limites de
//! transfert ([`CF_TRANSFER_LIMITS`], cf. [`crate::transfer_limit_store`]) : un
//! CF de plus par ledger coûterait des memtables pour trois petites tables.
//! Leurs préfixes (`b`, `e`, `w`) sont disjoints de ceux des limites (`d`, `c`,
//! `f`).
//!
//! | Clé | Valeur | Rôle |
//! |-----|--------|------|
//! | `b'b' ‖ service_pk ‖ 0x00 ‖ batch_id` | id du bloc (UTF-8) | lot réglé — anti-rejeu, permanent |
//! | `b'e' ‖ jour (u64 BE) ‖ asset_id` | montant (décimal UTF-8) | créé ce jour pour l'actif |
//! | `b'w' ‖ jour (u64 BE) ‖ asset_id ‖ 0x00 ‖ identité` | montant (décimal UTF-8) | reçu ce jour par l'identité |
//!
//! Les espaces `e` et `w` sont triés par jour : le bloc `ChainDay` purge leurs
//! jours révolus avec les compteurs de transferts ([`purge_ranges_before`]).
//! L'identité est `ownership::address_identity`.
//!
//! **Aucune écriture hors du bloc qui la cause** : les mutations sont portées
//! par [`GameSettlementWrites`] dans le `WriteBatch` du bloc (cf.
//! [`crate::BlockWrite`]), en valeur absolue.

use anyhow::Result;
use rust_decimal::Decimal;

pub use crate::transfer_limit_store::CF_TRANSFER_LIMITS;

/// Clé d'un lot réglé (clé de service insensible à la casse).
pub fn batch_key(service_pk: &str, batch_id: &str) -> Vec<u8> {
    let mut k = Vec::with_capacity(2 + service_pk.len() + batch_id.len());
    k.push(b'b');
    k.extend_from_slice(service_pk.to_ascii_lowercase().as_bytes());
    k.push(0);
    k.extend_from_slice(batch_id.as_bytes());
    k
}

/// Première clé de l'espace `prefix` au jour `day`.
fn day_start(prefix: u8, day: u64) -> Vec<u8> {
    let mut k = Vec::with_capacity(9);
    k.push(prefix);
    k.extend_from_slice(&day.to_be_bytes());
    k
}

/// Clé du total créé pour `asset_id` au jour `day`.
pub fn emitted_key(day: u64, asset_id: &str) -> Vec<u8> {
    let mut k = day_start(b'e', day);
    k.extend_from_slice(asset_id.as_bytes());
    k
}

/// Clé du total reçu par `identity` en `asset_id` au jour `day`.
pub fn received_key(day: u64, asset_id: &str, identity: &str) -> Vec<u8> {
    let mut k = day_start(b'w', day);
    k.extend_from_slice(asset_id.as_bytes());
    k.push(0);
    k.extend_from_slice(identity.as_bytes());
    k
}

/// Plages `[début, fin)` qui couvrent tous les totaux de jeu des jours `< day`
/// (à purger au `ChainDay` du jour `day`). Les lots réglés n'y sont pas.
pub fn purge_ranges_before(day: u64) -> [(Vec<u8>, Vec<u8>); 2] {
    [
        (day_start(b'e', 0), day_start(b'e', day)),
        (day_start(b'w', 0), day_start(b'w', day)),
    ]
}

/// Mutations d'UN bloc `GameSettle`, écrites dans son `WriteBatch`. Valeurs
/// absolues (un `WriteBatch` ne retient que le dernier `put` d'une clé). Un
/// lot règle exactement un actif, un jour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameSettlementWrites {
    /// Clé du lot réglé ([`batch_key`]).
    pub batch_key: Vec<u8>,
    /// Bloc qui le règle.
    pub block_id: String,
    /// Jour du DAG du lot.
    pub day: u64,
    /// Actif créé.
    pub asset_id: String,
    /// Total créé ce jour pour l'actif, après ce bloc.
    pub emitted: Decimal,
    /// `(identité, total reçu ce jour après ce bloc)`.
    pub received: Vec<(String, Decimal)>,
}

/// Lecture de l'état du règlement de jeu (les écritures passent par le
/// `WriteBatch` du bloc, cf. [`GameSettlementWrites`]).
pub trait GameSettlementStorage: Send + Sync {
    /// Bloc qui a réglé `(service_pk, batch_id)`, s'il existe.
    fn settled_batch(&self, service_pk: &str, batch_id: &str) -> Result<Option<String>>;
    /// Total créé pour `asset_id` au jour `day` (0 si rien).
    fn emitted_on(&self, day: u64, asset_id: &str) -> Result<Decimal>;
    /// Total reçu par `identity` en `asset_id` au jour `day` (0 si rien).
    fn received_on(&self, day: u64, asset_id: &str, identity: &str) -> Result<Decimal>;
}

/// Décode un montant stocké ; `None` s'il est illisible.
pub fn decode_amount(v: &[u8]) -> Option<Decimal> {
    std::str::from_utf8(v).ok()?.parse::<Decimal>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_spaces_are_disjoint_and_days_sort() {
        let e5 = emitted_key(5, "edenite");
        let e6 = emitted_key(6, "a");
        let w5 = received_key(5, "edenite", "abc");
        let [(e_lo, e_hi), (w_lo, w_hi)] = purge_ranges_before(6);
        println!("emitted(5)={e5:?} emitted(6)={e6:?} received(5)={w5:?}");
        assert!(e5 < e6, "emitted totals sort by day first");
        assert!(e_lo <= e5 && e5 < e_hi && e6 >= e_hi, "day 5 purged at day 6, day 6 kept");
        assert!(w_lo <= w5 && w5 < w_hi);
        // Les lots sont hors des plages purgées.
        let b = batch_key("02AB", "batch-1");
        assert!(b < e_lo, "batches sort before every purged range");
        assert_eq!(batch_key("02ab", "x"), batch_key("02AB", "x"), "service key case-insensitive");
        // Disjoints des clés des limites de transfert (`d`, `c`, `f`).
        for k in [&b, &e5, &w5] {
            assert!(!matches!(k[0], b'd' | b'c' | b'f'), "prefix {} collides", k[0] as char);
        }
        // Un asset préfixe d'un autre ne collisionne pas côté reçus.
        assert_ne!(received_key(1, "ab", "c"), received_key(1, "a", "bc"));
        assert_eq!(decode_amount(b"12.5"), Some(Decimal::new(125, 1)));
        assert_eq!(decode_amount(b"x"), None);
    }
}
