//! Trait pour le stockage de la configuration runtime.
//!
//! Permet de persister et récupérer la RuntimeConfig et son historique
//! de changements depuis RocksDB.

use anyhow::Result;
use pms_config::{ConfigHistoryEntry, ConfigUpdate, RuntimeConfig};

/// Échec de [`ConfigStorage::apply_config_update_checked`].
#[derive(Debug, thiserror::Error)]
pub enum ConfigApplyError {
    /// Le contrôle de l'appelant a refusé le changement ; rien n'a été écrit.
    #[error("{0}")]
    Refused(String),
    /// Erreur de stockage, ou mise à jour invalide pour la config courante.
    #[error(transparent)]
    Storage(#[from] anyhow::Error),
}

/// Trait abstrayant le stockage de la configuration runtime.
///
/// Implémenté par RocksStore pour la persistance.
pub trait ConfigStorage: Send + Sync {
    /// Récupère la configuration runtime courante.
    ///
    /// Retourne la config par défaut si aucune n'a été persistée.
    fn get_runtime_config(&self) -> Result<RuntimeConfig>;

    /// Écrit une configuration runtime telle quelle, **sans contrôle ni
    /// verrou**. Brique interne des implémentations ; le code de consensus
    /// n'écrit la config que par [`ConfigStorage::apply_config_update_checked`].
    fn set_runtime_config(&self, config: &RuntimeConfig) -> Result<()>;

    /// Applique une mise à jour sans règle de gouvernance (bootstrap, tests).
    /// Sérialisée comme la variante contrôlée ; ne jamais l'utiliser pour un
    /// bloc reçu — celui-ci passe par `apply_config_update_checked`.
    fn apply_config_update(
        &self,
        update: &ConfigUpdate,
        block_id: &str,
        timestamp: i64,
    ) -> Result<RuntimeConfig> {
        Ok(self.apply_config_update_checked(update, block_id, timestamp, &|_| Ok(()))?)
    }

    /// Applique une mise à jour **seulement si `check` l'accepte**, `check`
    /// étant évalué sur la config exacte que la mise à jour modifie.
    ///
    /// L'implémentation DOIT faire lecture → `check` → écriture → historique de
    /// façon atomique vis-à-vis de toute autre écriture de config. Sinon deux
    /// mises à jour concurrentes partent de la même valeur : la plus lente
    /// écrase l'autre, et un `check` (« ce changement resserre-t-il ? ») peut
    /// être validé contre une valeur déjà périmée au moment de l'écriture.
    ///
    /// Sur [`ConfigApplyError::Refused`], rien n'est écrit.
    fn apply_config_update_checked(
        &self,
        update: &ConfigUpdate,
        block_id: &str,
        timestamp: i64,
        check: &dyn Fn(&RuntimeConfig) -> std::result::Result<(), String>,
    ) -> std::result::Result<RuntimeConfig, ConfigApplyError>;

    /// Ajoute une entrée à l'historique des changements de config.
    fn append_config_history(&self, entry: &ConfigHistoryEntry) -> Result<()>;

    /// Récupère l'historique complet des changements de config.
    fn get_config_history(&self) -> Result<Vec<ConfigHistoryEntry>>;
}
