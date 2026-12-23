//! Trait pour la lecture du token registry (assets custom).
//!
//! Abstrait l'accès aux `TokenMetadata` enregistrées via `TokenCreate`,
//! pour que le hot path de validation (`pms-core::net_adapter::persist`)
//! puisse vérifier `mint_authority` / `max_supply` / `decimals` (plan 2.3/2.4)
//! sans dépendre du type concret `RocksStore`.

use anyhow::Result;
use pms_types_payload::{SftClass, TokenMetadata};

/// Lecture du token registry. Implémenté par `RocksStore`
/// (CF `token_registry`, clé = `asset_id`, valeur = JSON `TokenMetadata`).
pub trait TokenRegistryStorage: Send + Sync {
    /// Récupère les métadonnées d'un asset custom, `None` si non enregistré.
    fn get_token(&self, asset_id: &str) -> Result<Option<TokenMetadata>>;
    /// Écrase les métadonnées d'un token **existant** (validées, sans contrôle
    /// d'unicité) — mutations de politique (ex: `RoyaltyUpdate`, protocole 2.7).
    fn put_token(&self, metadata: &TokenMetadata) -> Result<()>;
}

/// Registre des classes semi-fongibles (SFT, `pms-spec-semi-fungibles.md`).
/// Implémenté par `RocksStore` (CF `sft_classes`, clé = `asset_id` =
/// `"collection:class"`, valeur = JSON [`SftClass`]).
pub trait SftClassStorage: Send + Sync {
    /// Enregistre (ou écrase) une classe SFT.
    fn put_sft_class(&self, class: &SftClass) -> Result<()>;
    /// Récupère une classe par son `asset_id`, `None` si non enregistrée.
    fn get_sft_class(&self, asset_id: &str) -> Result<Option<SftClass>>;
    /// Liste toutes les classes (tous collections).
    fn list_sft_classes(&self) -> Result<Vec<SftClass>>;
    /// Liste les classes d'une collection (préfixe `"{collection_id}:"`).
    fn list_sft_classes_by_collection(&self, collection_id: &str) -> Result<Vec<SftClass>>;

    /// Enregistre le propriétaire (`creator`) d'une collection SFT (anti-squat,
    /// protocole 2.8, Q4). CF `sft_collections`, clé = `collection_id`, valeur =
    /// owner (adresse/pubkey du créateur de la 1ʳᵉ classe de la collection).
    fn put_collection_owner(&self, collection_id: &str, owner: &str) -> Result<()>;
    /// Récupère le propriétaire d'une collection, `None` si non réclamée.
    fn get_collection_owner(&self, collection_id: &str) -> Result<Option<String>>;
}

/// Résolution de la politique de sponsorisation d'un asset (protocole 2.9).
///
/// Trait séparé pour une raison précise : l'implémentation par défaut ci-dessous
/// est CORRECTE mais non cachée, ce qui convient aux mocks et aux backends
/// alternatifs ; `RocksStore` la surcharge par une version cachée et pré-parsée,
/// sans quoi le chemin de facturation ferait un point-read + un `from_slice` du
/// `TokenMetadata` entier + quatre parses décimaux par transaction sponsorisée.
pub trait AssetPolicyStorage: TokenRegistryStorage + SftClassStorage {
    /// `None` = asset inconnu. Ordre de résolution : token, puis classe SFT —
    /// le MÊME que `resolve_asset_metadata_strict` côté consensus.
    fn resolve_asset_policy(
        &self,
        asset_id: &str,
    ) -> anyhow::Result<Option<std::sync::Arc<pms_types_payload::ResolvedAssetPolicy>>> {
        let meta = match self.get_token(asset_id)? {
            Some(m) => Some(m),
            None => self.get_sft_class(asset_id)?.map(|c| c.to_token_metadata()),
        };
        Ok(meta.map(|m| std::sync::Arc::new(m.resolve_sponsor_policy())))
    }
}

// Pas de blanket impl : `RocksStore` fournit une version CACHÉE
// (`rocks_store/token_registry.rs`), et un blanket la rendrait inatteignable
// pour les appelants génériques. Un backend alternatif implémente le trait avec
// le corps par défaut (`impl AssetPolicyStorage for MonStore {}`), qui reste
// correct — seulement non caché.

/// Supertrait « moteur complet » : l'union des capacités de stockage que
/// `CoreAdapter` exige. UNE seule définition de la liste — les impl blocks
/// génériques écrivent `S: EngineStorage` au lieu de recopier (et faire
/// diverger) 7 listes de bounds. Blanket impl : tout type qui satisfait les
/// sous-traits EST un EngineStorage.
pub trait EngineStorage:
    crate::DagStorage
    + crate::NftStorage
    + crate::ConfigStorage
    + crate::ClosedLoopSupplyStorage
    + crate::GovernanceStorage
    + crate::NodeRewardsStorage
    + crate::ComplianceStorage
    + crate::coordinator_key_store::CoordinatorKeyStorage
    + TokenRegistryStorage
    + SftClassStorage
    + crate::sponsor_pool_store::SponsorPoolStorage
    + crate::sponsor_allowlist_store::SponsorAllowlistStorage
    + crate::acceptor_store::AcceptorStorage
    + crate::transfer_limit_store::TransferLimitStorage
    + crate::game_settlement_store::GameSettlementStorage
    + crate::holder_reward_store::HolderRewardStorage
    + crate::authority_request_store::AuthorityRequestStorage
    + AssetPolicyStorage
    + Send
    + Sync
    + 'static
{
}

impl<T> EngineStorage for T where
    T: crate::DagStorage
        + crate::NftStorage
        + crate::ConfigStorage
        + crate::ClosedLoopSupplyStorage
        + crate::GovernanceStorage
        + crate::NodeRewardsStorage
        + crate::ComplianceStorage
        + crate::coordinator_key_store::CoordinatorKeyStorage
        + TokenRegistryStorage
        + SftClassStorage
        + crate::sponsor_pool_store::SponsorPoolStorage
        + crate::sponsor_allowlist_store::SponsorAllowlistStorage
        + crate::acceptor_store::AcceptorStorage
        + crate::transfer_limit_store::TransferLimitStorage
        + crate::game_settlement_store::GameSettlementStorage
        + crate::holder_reward_store::HolderRewardStorage
        + crate::authority_request_store::AuthorityRequestStorage
        + AssetPolicyStorage
        + Send
        + Sync
        + 'static
{
}
