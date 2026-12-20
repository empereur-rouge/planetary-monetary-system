//! État de consensus des limites de transfert (0.35.0 phase A6).
//!
//! Un seul column family, `transfer_limits`, à trois espaces de clés préfixés
//! (un CF de plus par ledger coûte des memtables : trois CF pour trois petites
//! tables auraient triplé ce coût) :
//!
//! | Clé | Valeur | Rôle |
//! |-----|--------|------|
//! | `b'd'` | jour (u64 BE) | jour du DAG courant (dernier `ChainDay`) |
//! | `b'c' ‖ jour (u64 BE) ‖ identité` | nombre (u32 BE) | transferts émis ce jour-là |
//! | `b'f' ‖ identité` | jour (u64 BE) | jour où l'identité a été créditée pour la première fois |
//!
//! Le règlement des gains de jeu (0.36.0 B1) loge ses espaces `b`, `e`, `w`
//! dans ce même CF — cf. [`crate::game_settlement_store`].
//!
//! L'identité est `ownership::address_identity` (les formes hex et bech32m d'une
//! même clé collapsent). Les compteurs d'un jour sont triés par jour, ce qui
//! permet au bloc `ChainDay` de purger tous les jours révolus d'un seul
//! `delete_range`.
//!
//! **Aucune écriture hors du bloc qui la cause** : les mutations sont portées
//! par [`TransferLimitWrites`] dans le `WriteBatch` du bloc (cf.
//! [`crate::BlockWrite`]), en valeur absolue calculée par le producteur.

use anyhow::Result;

/// Nom du column family.
pub const CF_TRANSFER_LIMITS: &str = "transfer_limits";

/// Clé du jour courant du DAG.
pub const KEY_CHAIN_DAY: &[u8] = b"d";

/// Clé du compteur de transferts de `identity` au jour `day`.
pub fn counter_key(day: u64, identity: &str) -> Vec<u8> {
    let mut k = counter_day_start(day);
    k.extend_from_slice(identity.as_bytes());
    k
}

/// Première clé de compteur du jour `day` : la plage
/// `[counter_day_start(0), counter_day_start(d))` couvre tous les jours `< d`.
pub fn counter_day_start(day: u64) -> Vec<u8> {
    let mut k = Vec::with_capacity(9);
    k.push(b'c');
    k.extend_from_slice(&day.to_be_bytes());
    k
}

/// Clé du jour de premier crédit de `identity`.
pub fn first_seen_key(identity: &str) -> Vec<u8> {
    let mut k = Vec::with_capacity(1 + identity.len());
    k.push(b'f');
    k.extend_from_slice(identity.as_bytes());
    k
}

/// Mutations des limites de transfert causées par UN bloc, écrites dans son
/// `WriteBatch`. Valeurs absolues (un `WriteBatch` ne retient que le dernier
/// `put` d'une clé : un delta y perdrait une mutation).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TransferLimitWrites {
    /// `(identité, jour, nombre de transferts après ce bloc)`.
    pub counters: Vec<(String, u64, u32)>,
    /// `(identité, jour de premier crédit)` — uniquement des identités
    /// jusque-là inconnues.
    pub first_seen: Vec<(String, u64)>,
    /// Nouveau jour du DAG (bloc `ChainDay`). Purge aussi les compteurs des
    /// jours antérieurs.
    pub chain_day: Option<u64>,
}

impl TransferLimitWrites {
    /// Rien à écrire ?
    pub fn is_empty(&self) -> bool {
        self.counters.is_empty() && self.first_seen.is_empty() && self.chain_day.is_none()
    }
}

/// Lecture de l'état des limites de transfert (les écritures passent par le
/// `WriteBatch` du bloc, cf. [`TransferLimitWrites`]).
pub trait TransferLimitStorage: Send + Sync {
    /// Jour courant du DAG (0 tant qu'aucun `ChainDay` n'a été écrit).
    fn chain_day(&self) -> Result<u64>;
    /// Transferts émis par `identity` au jour `day` (0 si aucun).
    fn transfer_count(&self, day: u64, identity: &str) -> Result<u32>;
    /// Jour de premier crédit de `identity`, s'il est connu.
    fn first_seen_day(&self, identity: &str) -> Result<Option<u64>>;
}

/// Décode un u64 big-endian ; `None` si la valeur n'a pas 8 octets.
pub fn decode_u64(v: &[u8]) -> Option<u64> {
    v.try_into().ok().map(u64::from_be_bytes)
}

/// Décode un u32 big-endian ; `None` si la valeur n'a pas 4 octets.
pub fn decode_u32(v: &[u8]) -> Option<u32> {
    v.try_into().ok().map(u32::from_be_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_spaces_do_not_overlap_and_days_sort() {
        let a = counter_key(5, "abc");
        let b = counter_key(6, "aaa");
        println!("counter(5,abc)={a:?} counter(6,aaa)={b:?}");
        assert!(a < b, "counters sort by day first");
        assert!(counter_day_start(5) <= a && a < counter_day_start(6));
        // Le jour courant et les premiers crédits sont hors de toute plage de compteurs.
        assert!(KEY_CHAIN_DAY > counter_day_start(u64::MAX).as_slice());
        assert!(first_seen_key("x").as_slice() > counter_day_start(u64::MAX).as_slice());
        assert_eq!(decode_u64(&7u64.to_be_bytes()), Some(7));
        assert_eq!(decode_u32(&[0, 0, 0, 9]), Some(9));
        assert_eq!(decode_u32(&[1, 2]), None);
    }
}
