//! Registre des **accepteurs** du réseau (protocole 2.10 P3).
//!
//! ## À quoi ça sert
//!
//! En [mode restreint](pms_config::RuntimeConfig::restricted_mode), un transfert
//! ne peut aller que vers une adresse **inscrite au registre** : c'est la
//! propriété qui distingue une monnaie de boucle fermée (des « bits ») d'un
//! moyen de paiement librement transmissible. Un utilisateur peut payer un
//! accepteur ; il ne peut pas payer un autre utilisateur.
//!
//! Sans cette règle, le mode restreint ne ferait que retirer la custody : les
//! avoirs resteraient librement cessibles de pair à pair, donc indiscernables
//! d'un moyen de paiement.
//!
//! ## Pourquoi le registre vit sur le DAG
//!
//! Un registre de config serait modifiable sans trace. Ici, chaque inscription
//! et chaque retrait passe par un bloc `AcceptorUpdate` signé du Coordinator :
//! **qui a été inscrit, quand, et par quel bloc** est reconstructible depuis le
//! DAG seul. C'est la règle générale du projet (« toute mutation d'état
//! persistante DOIT être enregistrée comme un bloc dans le DAG ») et c'est aussi
//! ce qui rend la composition du réseau opposable : on peut prouver a posteriori
//! que le réseau était limité à N accepteurs à une date donnée.
//!
//! Ce CF est donc un **index de lecture rapide** reconstruit depuis les blocs,
//! pas la source de vérité — exactement comme les autres registres du moteur.
//!
//! ## Modèle de données
//!
//! CF `acceptors`, clé `identity` → valeur vide (présence = inscrit). Pas de
//! dimension asset, contrairement à [`crate::sponsor_allowlist_store`] : le
//! registre décrit **le réseau**, pas la politique d'un émetteur. Un accepteur
//! l'est pour tous les actifs qui circulent sur ce ledger.
//!
//! ## Pourquoi une IDENTITÉ et pas une adresse
//!
//! Même raison que l'allowlist de sponsorisation : une clé apparaît sous trois
//! formes dans le protocole (bech32m canonique, pubkey hex compressée, non
//! compressée). Inscrire la forme bech32m et voir arriver une transaction dont
//! l'output vise la forme pubkey-hex ferait échouer le lookup et **rejetterait un
//! paiement vers un accepteur pourtant inscrit**.
//!
//! Les clés stockées sont donc des
//! `pms_core::validations::ownership::address_identity`. **La normalisation est à
//! la charge de l'appelant** : `pms-storage` ne dépend pas de `pms-core` (c'est
//! l'inverse), et dupliquer ici la dérivation d'identité créerait la divergence à
//! deux couches que `CLAUDE.md` interdit.

use anyhow::Result;

/// CRUD du registre d'accepteurs.
///
/// Toutes les méthodes prennent une **identité normalisée**, jamais une adresse
/// brute — cf. doc du module.
pub trait AcceptorStorage: Send + Sync {
    /// L'identité est-elle un accepteur inscrit ?
    ///
    /// Appelé sur le **chemin chaud de validation** : une lecture RocksDB par
    /// output de transaction, uniquement quand le mode restreint est actif.
    fn is_acceptor(&self, identity: &str) -> Result<bool>;

    /// Inscrit (`active = true`) ou retire (`active = false`) une identité.
    ///
    /// Idempotent dans les deux sens : ré-inscrire un accepteur déjà présent ou
    /// retirer un absent ne sont pas des erreurs. C'est ce qui rend le rejeu
    /// d'un bloc `AcceptorUpdate` (re-gossip, replay au boot) sans effet de bord.
    fn set_acceptor(&self, identity: &str, active: bool) -> Result<()>;

    /// Liste les accepteurs inscrits (audit, preuve de composition du réseau).
    fn list_acceptors(&self) -> Result<Vec<String>>;
}
