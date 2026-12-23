//! État de consensus des récompenses aux détenteurs (0.40.0 B3).
//!
//! Logé dans le column family des limites de transfert
//! ([`CF_TRANSFER_LIMITS`]) comme l'état du règlement de jeu. Les préfixes
//! `h` et `l` sont disjoints de ceux déjà pris (`d`, `c`, `f` des limites ;
//! `b`, `e`, `w` du jeu ; `r` des approbations de l'autorité froide).
//!
//! | Clé | Valeur | Rôle |
//! |-----|--------|------|
//! | `b'h'` | JSON [`HolderRewardSchedule`] | calendrier du PMS natif (ledger main) |
//! | `b'h' ‖ 0x01 ‖ asset_id` | JSON [`HolderRewardSchedule`] | calendrier d'un actif custom |
//! | `b'l' ‖ txid ‖ 0x00 ‖ index (u32 BE)` | JSON [`HolderRewardLock`] | blocage indexé (B3c) |
//! | `b'u' ‖ début (u64 BE) ‖ txid ‖ 0x00 ‖ index (u32 BE)` | JSON [`HolderRewardDue`] | dû non réglé d'une période clôturée (B3d) |
//! | `b'k' ‖ début (u64 BE) ‖ actif` | JSON [`HolderRewardClosure`] | clôture d'une période (B3d ; actif vide = natif) |
//! | `b'i'` | vide | l'index des blocages est complet (rempli depuis le set UTXO à la première ouverture, cf. [`HolderRewardStorage::ensure_holder_reward_index`]) |
//!
//! Un outpoint n'appartient qu'à un actif : l'actif est dans la valeur, pas
//! dans la clé d'un blocage.
//!
//! **Aucune écriture hors du bloc qui la cause** (modèle B1) : la RAM du
//! moteur fait autorité, les mutations partent en valeur absolue dans le
//! `WriteBatch` du bloc ([`HolderRewardWrites`]), et l'état est rechargé de
//! RocksDB au démarrage. Une lecture illisible est une erreur, jamais un état
//! vide (fail-closed).

use anyhow::Result;
use pms_config::{HolderRewardClosure, HolderRewardDue, HolderRewardLock, HolderRewardSchedule};
use pms_types::{SpendCondition, TxOutput};

pub use crate::transfer_limit_store::CF_TRANSFER_LIMITS;

/// Préfixe de l'espace des calendriers.
pub const SCHEDULE_PREFIX: u8 = b'h';

/// Clé du calendrier de `asset_id` (`None` = PMS natif).
///
/// L'octet `0x01` sépare l'espace des actifs custom de la clé native : un
/// `asset_id` vide ne peut pas collisionner avec elle.
pub fn holder_reward_schedule_key(asset_id: Option<&str>) -> Vec<u8> {
    match asset_id {
        None => vec![SCHEDULE_PREFIX],
        Some(a) => {
            let mut k = Vec::with_capacity(2 + a.len());
            k.push(SCHEDULE_PREFIX);
            k.push(0x01);
            k.extend_from_slice(a.as_bytes());
            k
        }
    }
}

/// Préfixe de l'espace des blocages.
pub const LOCK_PREFIX: u8 = b'l';

/// Clé d'un blocage indexé.
pub fn holder_reward_lock_key(txid: &str, index: u32) -> Vec<u8> {
    let mut k = Vec::with_capacity(6 + txid.len());
    k.push(LOCK_PREFIX);
    k.extend_from_slice(txid.as_bytes());
    k.push(0);
    k.extend_from_slice(&index.to_be_bytes());
    k
}

/// Clé du marqueur « index des blocages complet ».
pub const INDEX_READY_KEY: &[u8] = b"i";

/// `true` si `out` est un blocage que l'index retient : `locked_until`, aucune
/// condition de dépense (ou `PubKey`), et pas une adresse du protocole (une
/// réserve de sponsorisation `spool1…` n'est pas un détenteur : la récompenser
/// casserait l'invariant public « UTXOs de la réserve = déposé − réglé »).
pub fn is_indexed_lock(out: &TxOutput) -> bool {
    out.locked_until.is_some() && matches!(out.spend_condition, None | Some(SpendCondition::PubKey))
        && !out.address.starts_with(pms_types::SPONSOR_POOL_PREFIX)
}

/// Préfixe des dus non réglés.
pub const DUE_PREFIX: u8 = b'u';
/// Préfixe des clôtures.
pub const CLOSURE_PREFIX: u8 = b'k';

/// Clé d'un dû : période, puis outpoint (un outpoint n'est qu'à un actif).
pub fn holder_reward_due_key(start_day: u64, txid: &str, index: u32) -> Vec<u8> {
    let mut k = Vec::with_capacity(14 + txid.len());
    k.push(DUE_PREFIX);
    k.extend_from_slice(&start_day.to_be_bytes());
    k.extend_from_slice(txid.as_bytes());
    k.push(0);
    k.extend_from_slice(&index.to_be_bytes());
    k
}

/// Clé d'une clôture (`None` = natif, actif vide dans la clé).
pub fn holder_reward_closure_key(asset_id: Option<&str>, start_day: u64) -> Vec<u8> {
    let asset = asset_id.unwrap_or("");
    let mut k = Vec::with_capacity(9 + asset.len());
    k.push(CLOSURE_PREFIX);
    k.extend_from_slice(&start_day.to_be_bytes());
    k.extend_from_slice(asset.as_bytes());
    k
}

/// L'actif d'une clé de calendrier (`None` = natif) ; `None` (externe) si la
/// clé n'en est pas une.
pub fn schedule_asset_of_key(key: &[u8]) -> Option<Option<String>> {
    match key {
        [SCHEDULE_PREFIX] => Some(None),
        [SCHEDULE_PREFIX, 0x01, asset @ ..] => std::str::from_utf8(asset).ok().map(|a| Some(a.to_string())),
        _ => None,
    }
}

/// Mutations des récompenses causées par UN bloc, écrites dans son
/// `WriteBatch` en valeur absolue (cf. [`crate::BlockWrite`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HolderRewardWrites {
    /// Calendriers écrits (`None` = PMS natif).
    pub schedules: Vec<(Option<String>, HolderRewardSchedule)>,
    /// Blocages écrits (créés, ou marqués dépensés).
    pub locks: Vec<HolderRewardLock>,
    /// Blocages retirés de l'index `(txid, index)`.
    pub locks_removed: Vec<(String, u32)>,
    /// Dus créés par une clôture.
    pub dues: Vec<HolderRewardDue>,
    /// Dus réglés `(début de période, txid, index)`.
    pub dues_paid: Vec<(u64, String, u32)>,
    /// Clôtures inscrites.
    pub closures: Vec<HolderRewardClosure>,
}

impl HolderRewardWrites {
    /// `true` si le bloc n'écrit rien.
    pub fn is_empty(&self) -> bool {
        self.schedules.is_empty()
            && self.locks.is_empty()
            && self.locks_removed.is_empty()
            && self.dues.is_empty()
            && self.dues_paid.is_empty()
            && self.closures.is_empty()
    }
}

/// Lecture de l'état des récompenses d'un ledger (les écritures du consensus
/// passent par le `WriteBatch` du bloc, cf. [`HolderRewardWrites`]).
pub trait HolderRewardStorage: Send + Sync {
    /// Calendrier de `asset_id` (`None` = PMS natif), s'il existe. `Err` si la
    /// valeur stockée est illisible.
    fn holder_reward_schedule(&self, asset_id: Option<&str>) -> Result<Option<HolderRewardSchedule>>;

    /// Tous les calendriers (rechargement au démarrage). `Err` si l'un est
    /// illisible.
    fn holder_reward_schedules(&self) -> Result<Vec<(Option<String>, HolderRewardSchedule)>>;

    /// Tous les blocages indexés (rechargement au démarrage). `Err` si l'un
    /// est illisible.
    fn holder_reward_locks(&self) -> Result<Vec<HolderRewardLock>>;

    /// Tous les dus non réglés (rechargement au démarrage).
    fn holder_reward_dues(&self) -> Result<Vec<HolderRewardDue>>;

    /// Toutes les clôtures inscrites (rechargement au démarrage).
    fn holder_reward_closures(&self) -> Result<Vec<HolderRewardClosure>>;

    /// Rend l'index des blocages complet s'il ne l'est pas encore (première
    /// ouverture d'une base d'avant 0.40.0) : y inscrit, depuis le set UTXO,
    /// chaque blocage encore utile au jour du DAG courant (jour de création 0 :
    /// il existait avant toute période, aucune politique n'étant possible
    /// avant 0.40.0), puis pose le marqueur — le même index qu'un nœud qui
    /// rejoue le DAG depuis la genèse. Une migration, pas une mutation de
    /// consensus. `Some(n)` : `n` blocages inscrits ; `None` : déjà complet.
    fn ensure_holder_reward_index(&self) -> Result<Option<usize>>;

    /// Efface l'index des blocages et son marqueur (outillage de test et de
    /// réparation : le prochain démarrage le reconstruit).
    fn reset_holder_reward_index(&self) -> Result<()>;

    /// Écrit le calendrier de `asset_id` hors de tout bloc. **Jamais** par le
    /// consensus (qui passe par le `WriteBatch`) : outillage de test et de
    /// réparation seulement.
    fn put_holder_reward_schedule(
        &self,
        asset_id: Option<&str>,
        schedule: &HolderRewardSchedule,
    ) -> Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_keys_are_disjoint_from_other_spaces() {
        let native = holder_reward_schedule_key(None);
        let eden = holder_reward_schedule_key(Some("edenite"));
        let empty = holder_reward_schedule_key(Some(""));
        println!("native={native:?} edenite={eden:?} empty={empty:?}");
        assert_ne!(native, empty, "an empty asset id never reads the native schedule");
        assert!(eden.starts_with(&[b'h', 0x01]));
        for k in [&native, &eden] {
            assert!(!matches!(k[0], b'd' | b'c' | b'f' | b'b' | b'e' | b'w' | b'r'), "prefix {} collides", k[0] as char);
        }
        // Les clés existantes n'entrent pas dans l'espace `h`.
        assert_ne!(crate::batch_key("02ab", "x")[0], b'h');
        assert_ne!(crate::authority_request_key("x")[0], b'h');
        assert_eq!(schedule_asset_of_key(&native), Some(None));
        assert_eq!(schedule_asset_of_key(&eden), Some(Some("edenite".into())));
        assert_eq!(schedule_asset_of_key(b"hx"), None);

        // Blocages : préfixe `l`, un outpoint par clé, sans ambiguïté.
        let l0 = holder_reward_lock_key("ab", 1);
        let l1 = holder_reward_lock_key("ab", 256);
        println!("lock(ab,1)={l0:?} lock(ab,256)={l1:?}");
        assert_eq!(l0[0], b'l');
        assert_ne!(l0, l1);
        assert!(!matches!(l0[0], b'd' | b'c' | b'f' | b'b' | b'e' | b'w' | b'r' | b'h'));

        // Dus et clôtures : préfixes neufs, triés par période.
        let u1 = holder_reward_due_key(5, "ab", 1);
        let u2 = holder_reward_due_key(6, "aa", 0);
        assert!(u1 < u2, "dues sort by period first");
        assert_ne!(holder_reward_closure_key(None, 5), holder_reward_closure_key(Some("x"), 5));
        for k in [&u1, &holder_reward_closure_key(None, 5)] {
            assert!(!matches!(k[0], b'd' | b'c' | b'f' | b'b' | b'e' | b'w' | b'r' | b'h' | b'l'), "prefix {} collides", k[0] as char);
        }
    }
}
