//! Stockage des pools de sponsorisation du gaz, **par asset** (protocole 2.9).
//!
//! ## Modèle de données
//! - `asset_id` → [`SponsorPool`] (JSON sérialisé), CF `sponsor_pools`
//! - La réserve PMS elle-même vit en UTXOs sur `sponsor_pool_address(asset_id)` ;
//!   cette CF ne porte que la **comptabilité** (cumuls déposé / franchise /
//!   consommé / réglé).
//!
//! ## Ce qui remplace le `GasPoolStorage` per-ledger
//!
//! L'ancien `gas_pools` était keyé par ledger et **n'était adossé à rien** : son
//! endpoint de dépôt écrivait directement en base, sans qu'un seul PMS soit
//! débité de qui que ce soit et sans bloc DAG. Ici, `deposited` ne monte QUE
//! lorsqu'un `SponsorDeposit` a réellement verrouillé des UTXOs sur l'adresse de
//! réserve — l'invariant `Σ UTXOs(réserve) == deposited − settled` est
//! vérifiable par n'importe quel auditeur.

use anyhow::Result;
use pms_types_economics::SponsorPool;
use rust_decimal::Decimal;

/// CRUD des pools de sponsorisation.
///
/// Les mutations de solde ne passent PAS par ce trait dans le chemin chaud : la
/// consommation est appliquée au commit-point du bloc, sous un lock par asset,
/// et écrite dans le MÊME `WriteBatch` que le bloc (cf.
/// `pms-spec-gas-sponsorship.md` §6). Ce trait sert aux lectures, à
/// l'initialisation et aux chemins hors-consensus.
pub trait SponsorPoolStorage: Send + Sync {
    /// Lit le pool d'un asset. `None` = aucun pool (asset jamais sponsorisé).
    fn get_sponsor_pool(&self, asset_id: &str) -> Result<Option<SponsorPool>>;

    /// Crée ou remplace le pool d'un asset.
    fn put_sponsor_pool(&self, pool: &SponsorPool) -> Result<()>;

    /// Liste tous les pools (audit, proof-of-reserves).
    fn list_sponsor_pools(&self) -> Result<Vec<SponsorPool>>;

    /// Crée le pool d'un asset s'il n'existe pas, en y créditant la franchise
    /// d'amorçage. **No-op si le pool existe déjà** — la franchise est offerte
    /// une seule fois par asset, sinon recréer un asset la re-créditerait.
    ///
    /// Renvoie `true` si un pool a été créé.
    fn ensure_sponsor_pool(
        &self,
        asset_id: &str,
        franchise: Decimal,
        now_ms: i64,
    ) -> Result<bool> {
        if self.get_sponsor_pool(asset_id)?.is_some() {
            return Ok(false);
        }
        self.put_sponsor_pool(&SponsorPool::with_franchise(
            asset_id.to_string(),
            franchise,
            now_ms,
        ))?;
        Ok(true)
    }
}
