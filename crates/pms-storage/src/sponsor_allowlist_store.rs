//! Allowlist de sponsorisation, **par asset** (protocole 2.9 P4b, §8).
//!
//! ## À quoi ça sert
//!
//! `allowlist_only = true` est le mode le plus restrictif de la sponsorisation :
//! seules les adresses inscrites par l'émetteur voient leurs frais couverts par
//! la réserve. C'est le mode d'un token d'entreprise dont les utilisateurs sont
//! connus (employés, clients enrôlés) — n'importe qui peut détenir le token,
//! mais seuls les inscrits transigent aux frais de l'émetteur.
//!
//! ## Modèle de données
//!
//! CF `sponsor_allowlist`, clé `asset_id \0 identity` → valeur vide. Le préfixe
//! `asset_id \0` rend le listing par asset un simple scan préfixé, et le
//! séparateur `\0` interdit toute ambiguïté (`asset_id` est validé sans octet
//! nul par le registre de tokens).
//!
//! ## Pourquoi une IDENTITÉ et pas une adresse
//!
//! Une même clé peut apparaître sous trois formes dans le protocole : bech32m
//! canonique, pubkey hex compressée, pubkey hex non compressée. Inscrire la
//! forme bech32m et voir arriver une transaction dont l'input est détenu en
//! pubkey-hex (la forme que produit le SDK) ferait échouer le lookup, donc
//! refuserait de sponsoriser un utilisateur pourtant inscrit — silencieusement.
//!
//! Les clés stockées sont donc des `pms_core::validations::ownership::address_identity`.
//! **La normalisation est à la charge de l'appelant** : `pms-storage` ne dépend
//! pas de `pms-core` (c'est l'inverse), et dupliquer ici la dérivation
//! d'identité créerait exactement le genre de divergence à deux couches que
//! `CLAUDE.md` interdit. Les deux appelants réels (le handler d'API et le
//! consensus) vivent au-dessus de `pms-core` et ont la fonction sous la main.

use anyhow::Result;

/// Séparateur de la clé composite `asset_id \0 identity`.
pub const ALLOWLIST_SEP: u8 = 0;

/// Construit la clé composite d'une entrée d'allowlist.
///
/// `identity` DOIT déjà être normalisée (cf. doc du module).
pub fn allowlist_key(asset_id: &str, identity: &str) -> Vec<u8> {
    let mut k = Vec::with_capacity(asset_id.len() + 1 + identity.len());
    k.extend_from_slice(asset_id.as_bytes());
    k.push(ALLOWLIST_SEP);
    k.extend_from_slice(identity.as_bytes());
    k
}

/// Préfixe de scan de toutes les entrées d'un asset.
pub fn allowlist_prefix(asset_id: &str) -> Vec<u8> {
    let mut k = Vec::with_capacity(asset_id.len() + 1);
    k.extend_from_slice(asset_id.as_bytes());
    k.push(ALLOWLIST_SEP);
    k
}

/// CRUD de l'allowlist de sponsorisation.
///
/// Toutes les méthodes prennent une **identité normalisée**, jamais une adresse
/// brute — cf. doc du module.
pub trait SponsorAllowlistStorage: Send + Sync {
    /// L'identité est-elle inscrite sur l'allowlist de cet asset ?
    fn is_sponsor_allowed(&self, asset_id: &str, identity: &str) -> Result<bool>;

    /// Inscrit (`allowed = true`) ou retire (`allowed = false`) une identité.
    ///
    /// Idempotent dans les deux sens : ré-inscrire une identité déjà présente ou
    /// retirer une absente ne sont pas des erreurs. C'est ce qui permet à
    /// l'endpoint d'être rejouable sans effet de bord.
    fn set_sponsor_allowed(&self, asset_id: &str, identity: &str, allowed: bool) -> Result<()>;

    /// Liste les identités inscrites pour un asset (audit, UI de l'émetteur).
    ///
    /// Pas de `count_*` à côté : la seule implémentation matérialise déjà la
    /// liste pour la compter, donc un compteur séparé ne serait pas moins cher
    /// — juste une seconde définition à garder cohérente.
    fn list_sponsor_allowed(&self, asset_id: &str) -> Result<Vec<String>>;
}
