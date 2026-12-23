//! Calendrier des politiques de récompense aux détenteurs (0.40.0 B3).
//!
//! Une clé par actif, logée dans le column family des limites de transfert
//! ([`CF_TRANSFER_LIMITS`]) comme l'état du règlement de jeu : le préfixe `h`
//! est disjoint de ceux déjà pris (`d`, `c`, `f` des limites ; `b`, `e`, `w` du
//! jeu ; `r` des approbations de l'autorité froide).
//!
//! | Clé | Valeur | Rôle |
//! |-----|--------|------|
//! | `b'h'` | JSON [`HolderRewardSchedule`] | PMS natif (ledger main) |
//! | `b'h' ‖ 0x01 ‖ asset_id` | JSON [`HolderRewardSchedule`] | actif custom |
//!
//! **Même modèle de durabilité que le registre des actifs et la config** :
//! l'arm de consensus qui inscrit un changement (`HolderRewardPolicySet`, ou la
//! mise à jour de config qui change la politique native) écrit le calendrier en
//! valeur absolue, sous le verrou du calendrier du ledger, après toutes ses
//! vérifications. Une lecture illisible est une erreur, jamais un calendrier
//! vide : le consensus refuse alors le bloc (fail-closed).

use anyhow::Result;
use pms_config::HolderRewardSchedule;

pub use crate::transfer_limit_store::CF_TRANSFER_LIMITS;

/// Clé du calendrier de `asset_id` (`None` = PMS natif).
///
/// L'octet `0x01` sépare l'espace des actifs custom de la clé native : un
/// `asset_id` vide ne peut pas collisionner avec elle.
pub fn holder_reward_schedule_key(asset_id: Option<&str>) -> Vec<u8> {
    match asset_id {
        None => vec![b'h'],
        Some(a) => {
            let mut k = Vec::with_capacity(2 + a.len());
            k.push(b'h');
            k.push(0x01);
            k.extend_from_slice(a.as_bytes());
            k
        }
    }
}

/// Lecture et écriture du calendrier des récompenses d'un ledger.
pub trait HolderRewardStorage: Send + Sync {
    /// Calendrier de `asset_id` (`None` = PMS natif), s'il existe. `Err` si la
    /// valeur stockée est illisible.
    fn holder_reward_schedule(&self, asset_id: Option<&str>) -> Result<Option<HolderRewardSchedule>>;

    /// Écrit le calendrier de `asset_id` (valeur absolue). Réservé à l'arm de
    /// consensus qui l'a calculé.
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
    }
}
