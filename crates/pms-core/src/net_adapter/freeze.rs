//! Gel des **parties** d'un output ou d'une dépense (0.40.0, reste de 0.38.0 B7
//! §5).
//!
//! Jusqu'à 0.39.0, le consensus ne comparait au registre des gels que
//! l'adresse d'un output. Deux chemins y échappaient :
//! - **MultiSig** : l'adresse `msig1…` n'est la clé de personne ; une clé gelée
//!   membre de l'ensemble pouvait recevoir sous une sortie MultiSig et la
//!   dépenser (seule, en 1-of-1, ou avec ses cosignataires) ;
//! - **HashLock** : n'importe quelle clé peut signer la dépense (le secret est
//!   l'autorisation) ; une clé gelée qui connaît le secret dépensait.
//!
//! Désormais une partie est gelée si l'adresse l'est **ou** si une clé de
//! l'ensemble MultiSig l'est, et une dépense est refusée si une clé qui la
//! signe (principale ou cosignataire) est gelée. Les identités sont celles du
//! registre (`address_identity`) : la forme d'une clé ne change rien.
//!
//! **Fail-closed** : un registre illisible compte comme un gel.

use pms_types::{SpendCondition, TxOutput, Unlock};

use crate::CoreAdapter;

impl<S> CoreAdapter<S>
where
    S: pms_storage::EngineStorage,
{
    /// `true` si l'identité est gelée, ou si le registre ne répond pas (le
    /// refus porte alors le message d'un gel ; la cause est journalisée).
    pub(super) fn frozen_or_unreadable(&self, address: &str) -> bool {
        self.store.is_frozen(address).unwrap_or_else(|e| {
            tracing::error!("compliance registry unreadable, refusing (fail-closed): {e}");
            true
        })
    }

    /// L'adresse ou la clé gelée parmi les parties d'un output : son adresse
    /// et, sous [`SpendCondition::MultiSig`], chaque clé de l'ensemble.
    pub(crate) fn frozen_party_of(&self, out: &TxOutput) -> Option<String> {
        if self.frozen_or_unreadable(&out.address) {
            return Some(out.address.clone());
        }
        if let Some(SpendCondition::MultiSig { pubkeys, .. }) = &out.spend_condition {
            return pubkeys.iter().find(|pk| self.frozen_or_unreadable(pk)).cloned();
        }
        None
    }

    /// La première partie gelée parmi des outputs (cf. [`Self::frozen_party_of`]).
    pub(crate) fn frozen_party_among(&self, outputs: &[TxOutput]) -> Option<String> {
        outputs.iter().find_map(|o| self.frozen_party_of(o))
    }

    /// La clé gelée parmi celles qui signent une dépense : la clé principale de
    /// chaque `Unlock` et ses cosignataires.
    pub(crate) fn frozen_signer_of(&self, unlocks: &[Unlock]) -> Option<String> {
        unlocks
            .iter()
            .flat_map(|u| {
                std::iter::once(u.pubkey_hex.as_str()).chain(u.cosigners.iter().map(|c| c.pubkey_hex.as_str()))
            })
            .find(|pk| self.frozen_or_unreadable(pk))
            .map(str::to_string)
    }
}
